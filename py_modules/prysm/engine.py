"""Starting, watching and stopping a stream.

One pipeline per method (the "stream_method" setting):

  MPEG-TS  server/stream_server.py on :7770 runs FFmpeg itself and restarts it
           when Gamescope changes the framebuffer format.
  WebRTC   MediaMTX, FFmpeg publishing rtsp://127.0.0.1:8554/screen to it, and
           stream_server.py --mode webrtc on :7770 (viewer page + WHEP relay).
  WebRTC with webrtc_engine = "rust"
           bin/prysm-engine on :7770 (viewer page, WHEP, WebRTC) and FFmpeg
           sending RTP to it on localhost (docs/specs/rust-engine-parity.md).

Everything here blocks while processes start (up to READY_TIMEOUT_S each), so
main.py calls it through asyncio.to_thread.
"""

from __future__ import annotations

import json
import logging
import os
import shutil
import signal
import socket
import subprocess
import time
import urllib.request
from typing import Callable

from . import config, network
from .capture import audio_output_args, capture_encode_args
from .devices import detect_drm_devices

READY_TIMEOUT_S = 5


class StartError(Exception):
    """Streaming could not start. The message is shown in the QAM toast."""


def wait_until(check: Callable[[], bool], timeout: float, interval: float = 0.2) -> bool:
    deadline = time.monotonic() + timeout
    while not check():
        if time.monotonic() >= deadline:
            return False
        time.sleep(interval)
    return True


def port_in_use(port: int) -> bool:
    with socket.socket() as s:
        s.settimeout(0.5)
        return s.connect_ex(("127.0.0.1", port)) == 0


def ensure_ports_free(ports: list[int]) -> None:
    """The readiness checks below only ask "does something answer on this port?".
    A Prysm process left over from a crash would answer too, so refuse instead."""
    busy = [p for p in ports if port_in_use(p)]
    if busy:
        raise StartError(
            f"Port {', '.join(map(str, busy))} is already in use, probably by Prysm processes left over "
            "from a crash. Restart Decky Loader (or the device) and try again.")


def http_json(url: str, timeout: float = 1) -> dict | None:
    try:
        with urllib.request.urlopen(url, timeout=timeout) as response:
            return json.loads(response.read())
    except (OSError, ValueError):
        return None


class ManagedProcess:
    """A child process in its own process group, logging to /tmp/prysm/<log_name>."""

    def __init__(self, name: str, cmd: list[str], log_name: str, env: dict[str, str]) -> None:
        self.name = name
        self.cmd = cmd
        self.log_name = log_name
        self.env = env
        self.proc: subprocess.Popen | None = None

    @property
    def log(self) -> str:
        return config.log_path(self.log_name)

    @property
    def alive(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    @property
    def exit_code(self) -> int | None:
        return None if self.proc is None else self.proc.poll()

    def start(self) -> None:
        with open(self.log, "a") as log:  # the child keeps its own copy of the fd
            self.proc = subprocess.Popen(
                self.cmd, env=self.env, stdin=subprocess.DEVNULL, stdout=log,
                stderr=subprocess.STDOUT, start_new_session=True,
            )

    def stop(self, timeout: float = 3) -> None:
        """SIGTERM the whole group, SIGKILL it if it is still there after `timeout`."""
        if self.proc is None:
            return
        try:
            os.killpg(self.proc.pid, signal.SIGTERM)  # own session → group id == pid
            self.proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(self.proc.pid, signal.SIGKILL)
                self.proc.wait(timeout=2)
            except (OSError, subprocess.TimeoutExpired):
                pass
        except OSError:  # already gone
            self.proc.poll()
        self.proc = None

    def start_and_wait(self, ready: Callable[[], bool]) -> None:
        """Start, then wait until `ready()` is true. Raises StartError if it exits or times out."""
        self.start()
        answered = wait_until(lambda: not self.alive or ready(), READY_TIMEOUT_S)
        if not self.alive:
            raise StartError(f"{self.name} exited ({self.exit_code}), see {self.log}")
        if not answered:
            raise StartError(f"{self.name} did not start within {READY_TIMEOUT_S} s, see {self.log}")


class Pipeline:
    """The processes behind one streaming method. Subclasses fill `processes` in start()."""

    method = ""

    def __init__(self, plugin_dir: str, quality: str, card: str, render: str, env: dict[str, str],
                 per_player: bool = False, audio: bool = False) -> None:
        self.per_player = per_player  # Rust engine only: one stream per PartyDeck player
        self.audio = audio  # the device's sound on the screen stream
        self.server_script = os.path.join(plugin_dir, "server", "stream_server.py")
        self.plugin_dir = plugin_dir
        self.quality = quality
        self.card = card
        self.render = render
        self.env = env
        self.processes: list[ManagedProcess] = []

    def start(self) -> None:
        raise NotImplementedError

    def stop(self) -> None:
        for process in reversed(self.processes):
            process.stop()

    def dead(self) -> list[ManagedProcess]:
        return [p for p in self.processes if not p.alive]

    def recover(self) -> bool:
        """Repair in place after some processes died. False → restart the whole pipeline."""
        return False

    def change_quality(self, quality: str) -> bool:
        """Switch to `quality` while viewers stay connected. False → restart the whole pipeline."""
        return False

    def _swap_ffmpeg(self, quality: str) -> bool:
        """WebRTC: only FFmpeg knows the quality. Replace it; the server and its
        viewer sessions stay, and the picture switches at the next keyframe."""
        old = self.ffmpeg
        old.stop()
        self.quality = quality
        self.ffmpeg = self._make_ffmpeg()
        self.processes = [self.ffmpeg if p is old else p for p in self.processes]
        self._start_capture()
        return True

    def _restart_capture_only(self) -> bool:
        """FFmpeg alone dies whenever Gamescope changes the framebuffer format:
        restart just FFmpeg and keep the server viewers are connected to."""
        if self.dead() != [self.ffmpeg]:
            return False
        try:
            self._start_capture()
            return True
        except Exception:  # anything: fall back to a full restart
            return False

    def stats(self) -> dict:
        """{"clients", "total_bytes", "capture_alive"}"""
        raise NotImplementedError

    def _python_server(self, *args: str) -> list[str]:
        # The system python3, not Decky's bundled interpreter.
        return ["python3", "-u", self.server_script, "--port", str(config.VIEWER_PORT), *args]


class MpegtsPipeline(Pipeline):
    method = "mpegts"

    def start(self) -> None:
        if not os.path.isfile(self.server_script):
            raise StartError(f"Stream server not found: {self.server_script}")
        ensure_ports_free([config.VIEWER_PORT])
        self.server = ManagedProcess(
            "Stream server",
            self._python_server("--quality", self.quality, "--card", self.card, "--render", self.render,
                                *(["--audio"] if self.audio else [])),
            "server.log", self.env,
        )
        self.processes = [self.server]
        self.server.start_and_wait(lambda: self._server_stats() is not None)

    def stats(self) -> dict:
        raw = self._server_stats() or {}
        return {
            "clients": raw.get("clients", 0),
            "total_bytes": raw.get("total_bytes", 0),
            "capture_alive": bool(raw.get("ffmpeg_alive")),
        }

    @staticmethod
    def _server_stats() -> dict | None:
        return http_json(f"http://127.0.0.1:{config.VIEWER_PORT}/stats")


class WebRtcPipeline(Pipeline):
    method = "webrtc"

    def start(self) -> None:
        mediamtx = os.path.join(self.plugin_dir, "bin", "mediamtx")
        if not os.path.isfile(mediamtx):
            raise StartError(f"MediaMTX not found: {mediamtx}")
        ensure_ports_free([config.VIEWER_PORT, *config.MEDIAMTX_TCP_PORTS])
        os.chmod(mediamtx, 0o755)
        self.mediamtx = ManagedProcess(
            "MediaMTX", [mediamtx, os.path.join(self.plugin_dir, "bin", "mediamtx.yml")],
            "mediamtx.log", self.env,
        )
        self.viewer = ManagedProcess("Viewer", self._python_server("--mode", "webrtc"), "viewer.log", self.env)
        self.ffmpeg = self._make_ffmpeg()
        self.processes = [self.mediamtx, self.viewer, self.ffmpeg]
        self.mediamtx.start_and_wait(lambda: self._paths() is not None)
        self.viewer.start_and_wait(
            lambda: http_json(f"http://127.0.0.1:{config.VIEWER_PORT}/api/streams") is not None)
        self._start_capture()

    def recover(self) -> bool:
        return self._restart_capture_only()

    def change_quality(self, quality: str) -> bool:
        return self._swap_ffmpeg(quality)

    def _make_ffmpeg(self) -> ManagedProcess:
        return ManagedProcess(
            "FFmpeg",
            ["ffmpeg", "-y", "-nostdin", "-hide_banner", "-loglevel", "warning",
             *capture_encode_args(self.quality, self.card, self.render, audio=self.audio),
             *(["-map", "0:v", "-map", "1:a", *audio_output_args("libopus")] if self.audio else []),
             "-f", "rtsp", "-rtsp_transport", "tcp", f"{config.MEDIAMTX_RTSP}/screen"],
            "ffmpeg_rtsp.log", self.env,
        )

    def stats(self) -> dict:
        paths = self._paths() or []
        return {
            "clients": sum(len(p.get("readers") or []) for p in paths),
            "total_bytes": sum(p.get("bytesSent", 0) for p in paths),
            "capture_alive": self.ffmpeg.alive,
        }

    def _start_capture(self) -> None:
        # MediaMTX marks "screen" ready once FFmpeg delivers video; a slow first
        # frame is fine, an exit is not.
        self.ffmpeg.start()
        wait_until(lambda: not self.ffmpeg.alive or self._screen_ready(), READY_TIMEOUT_S)
        if not self.ffmpeg.alive:
            raise StartError(f"FFmpeg exited ({self.ffmpeg.exit_code}), see {self.ffmpeg.log}")

    def _screen_ready(self) -> bool:
        return any(p.get("name") == "screen" and p.get("ready") for p in self._paths() or [])

    @staticmethod
    def _paths() -> list[dict] | None:
        data = http_json(f"{config.MEDIAMTX_API}/v3/paths/list")
        return None if data is None else data.get("items", [])


class RustWebRtcPipeline(Pipeline):
    """WebRTC served by the Rust engine; FFmpeg stays here, as in WebRtcPipeline."""

    method = "webrtc"

    def start(self) -> None:
        engine = os.path.join(self.plugin_dir, "bin", "prysm-engine")
        if not os.path.isfile(engine):
            raise StartError(f"Rust engine not found: {engine}")
        ensure_ports_free([config.VIEWER_PORT])  # UDP ports: the engine exits if it can't bind them
        os.chmod(engine, 0o755)
        rtp_port = config.RUST_RTP_PORTS["screen"]
        cmd = [engine, "--port", str(config.VIEWER_PORT),
               "--viewer", os.path.join(self.plugin_dir, "server", "viewer.html"),
               "--stream", f"screen={rtp_port}",
               "--webrtc-udp-port", str(config.RUST_WEBRTC_UDP_PORT)]
        if self.audio:
            cmd += ["--audio", f"screen={config.RUST_AUDIO_PORT}"]
        if self.per_player:
            helper = os.path.join(self.plugin_dir, "bin", "prysm-pwcapture")
            if not os.path.isfile(helper):
                raise StartError(f"Per-player helper not found: {helper}")
            os.chmod(helper, 0o755)
            cmd += ["--per-player", "--pwcapture", helper, "--render", self.render,
                    "--player-base-port", str(config.RUST_PLAYER_BASE_PORT), "--log-dir", config.LOG_DIR]
        self.engine = ManagedProcess("Rust engine", cmd, "engine.log", self.env)
        self.ffmpeg = self._make_ffmpeg()
        self.processes = [self.engine, self.ffmpeg]
        self.engine.start_and_wait(lambda: self._streams() is not None)
        self._start_capture()

    def recover(self) -> bool:
        return self._restart_capture_only()

    def stats(self) -> dict:
        raw = self._engine_stats() or {}
        return {
            "clients": raw.get("clients", 0),
            "total_bytes": raw.get("total_bytes", 0),
            "capture_alive": self.ffmpeg.alive and bool(raw.get("capture_alive")),
            "players": sum(1 for name in (raw.get("streams") or {}) if name.startswith("p")),
        }

    def change_quality(self, quality: str) -> bool:
        return self._swap_ffmpeg(quality)

    def _make_ffmpeg(self) -> ManagedProcess:
        return ManagedProcess(
            "FFmpeg",
            ["ffmpeg", "-y", "-nostdin", "-hide_banner", "-loglevel", "warning",
             *capture_encode_args(self.quality, self.card, self.render, audio=self.audio),
             *(["-map", "0:v"] if self.audio else []),
             # SPS/PPS before every keyframe: a viewer joining mid-stream can decode
             "-bsf:v", "dump_extra=freq=keyframe",
             "-f", "rtp", f"rtp://127.0.0.1:{config.RUST_RTP_PORTS['screen']}?pkt_size={config.RTP_PACKET_SIZE}",
             # RTP carries one track per output: the sound goes to its own port.
             *(["-map", "1:a", *audio_output_args("libopus"), "-f", "rtp",
                f"rtp://127.0.0.1:{config.RUST_AUDIO_PORT}?pkt_size={config.RTP_PACKET_SIZE}"]
               if self.audio else [])],
            "ffmpeg_webrtc.log", self.env,
        )

    def _start_capture(self) -> None:
        self.ffmpeg.start()
        wait_until(lambda: not self.ffmpeg.alive or self._screen_ready(), READY_TIMEOUT_S)
        if not self.ffmpeg.alive:
            raise StartError(f"FFmpeg exited ({self.ffmpeg.exit_code}), see {self.ffmpeg.log}")

    def _screen_ready(self) -> bool:
        return any(s.get("name") == "screen" and s.get("ready") for s in self._streams() or [])

    @staticmethod
    def _streams() -> list[dict] | None:
        data = http_json(f"http://127.0.0.1:{config.VIEWER_PORT}/api/streams")
        return None if data is None else data.get("streams", [])

    @staticmethod
    def _engine_stats() -> dict | None:
        return http_json(f"http://127.0.0.1:{config.VIEWER_PORT}/stats")


def pipeline_class(method: str, webrtc_engine: str) -> type[Pipeline]:
    if method != "webrtc":
        return MpegtsPipeline
    return RustWebRtcPipeline if webrtc_engine == "rust" else WebRtcPipeline


class StreamEngine:
    """Owns at most one running pipeline."""

    def __init__(self, plugin_dir: str, logger: logging.Logger) -> None:
        self._plugin_dir = plugin_dir
        self._log = logger
        self._pipeline: Pipeline | None = None
        self._quality = config.DEFAULT_QUALITY
        self._method = ""
        self._webrtc_engine = config.DEFAULT_WEBRTC_ENGINE
        self._per_player = False
        self._audio = False
        self.last_error = ""

    @property
    def running(self) -> bool:
        return self._pipeline is not None

    def start(self, quality: str, method: str, webrtc_engine: str = config.DEFAULT_WEBRTC_ENGINE,
              per_player: bool = False, audio: bool = False) -> None:
        """Start streaming. Raises StartError; nothing is left running when it does."""
        if self._pipeline:
            return
        os.makedirs(config.LOG_DIR, exist_ok=True)
        if shutil.which("ffmpeg") is None:
            raise StartError("ffmpeg not found on this system")
        card, render = detect_drm_devices()
        self._log.info(f"Starting {method} ({webrtc_engine}) {quality}: capture {card}, encoder {render}")
        wanted_audio = audio
        runtime = config.user_runtime_dir()
        pulse = os.path.join(runtime, "pulse", "native")
        env = {**os.environ, "XDG_RUNTIME_DIR": runtime, "PULSE_SERVER": f"unix:{pulse}"}
        if audio and not os.path.exists(pulse):
            self._log.warning(f"No sound server at {pulse}: streaming video only")
            audio = False
        pipeline = pipeline_class(method, webrtc_engine)(
            self._plugin_dir, quality, card, render, env, per_player=per_player and webrtc_engine == "rust",
            audio=audio)
        try:
            pipeline.start()
        except StartError:
            pipeline.stop()
            raise
        except Exception as e:  # anything unexpected still must not leave orphans
            pipeline.stop()
            raise StartError(f"Failed to start: {e}") from e
        self._pipeline, self._quality, self._method = pipeline, quality, method
        self._webrtc_engine, self._per_player, self._audio = webrtc_engine, per_player, wanted_audio

    def stop(self) -> None:
        if self._pipeline:
            self._pipeline.stop()
            self._pipeline = None
            self._log.info("Streaming stopped")

    def apply(self, quality: str, method: str, webrtc_engine: str = config.DEFAULT_WEBRTC_ENGINE,
              per_player: bool = False, audio: bool = False) -> None:
        """Bring a live stream to these settings. A quality change on WebRTC swaps
        only FFmpeg, so viewers stay connected; anything else restarts the stream
        (viewer pages reconnect by themselves). Raises StartError like start()."""
        pipeline = self._pipeline
        if pipeline is None:
            return
        same_otherwise = (method, webrtc_engine, per_player, audio) == (
            self._method, self._webrtc_engine, self._per_player, self._audio)
        if same_otherwise and quality == self._quality:
            return
        if same_otherwise:
            try:
                if pipeline.change_quality(quality):
                    self._quality = quality
                    self._log.info(f"Quality changed to {quality} while live")
                    return
            except Exception as e:  # anything: fall back to a full restart
                self._log.warning(f"Live quality change failed ({e}); restarting the stream")
        self.stop()
        self.start(quality, method, webrtc_engine, per_player, audio)

    def check_and_recover(self) -> bool:
        """Called every few seconds while streaming. Returns False when streaming
        has stopped for good; `last_error` then says why."""
        pipeline = self._pipeline
        if pipeline is None:
            return False
        dead = pipeline.dead()
        if not dead:
            return True
        self._log.warning("Restarting after exit: " + ", ".join(f"{p.name} ({p.exit_code})" for p in dead))
        if pipeline.recover():
            return True
        self.stop()
        try:
            self.start(self._quality, self._method, self._webrtc_engine, self._per_player, self._audio)
            return True
        except Exception as e:  # StartError, or anything unexpected: stop cleanly and say why
            self.stop()
            self.last_error = f"Streaming stopped: {e}"
            self._log.error(self.last_error)
            return False

    # Read by QAM polls without the lock: take the pipeline once.

    def stats(self) -> dict:
        pipeline = self._pipeline
        if pipeline is None:
            return {"clients": 0, "total_bytes": 0, "capture_alive": False, "quality": "", "method": ""}
        return {**pipeline.stats(), "quality": self._quality, "method": self._method}

    def viewer_url(self) -> str:
        return f"http://{config.local_ip()}:{config.VIEWER_PORT}/" if self._pipeline else ""

    def viewer_addresses(self) -> list[dict[str, str]]:
        """Local network URL first, then one per Tailscale/NetBird address; [] when idle."""
        if not self._pipeline:
            return []
        return network.viewer_addresses(config.VIEWER_PORT, config.local_ip())
