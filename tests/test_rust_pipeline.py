"""RustWebRtcPipeline (webrtc_engine = "rust"): command lines with fakes, and one run with
the real engine binary when it is available (CI's e2e job, or after `cargo build`)."""

import os
import shutil
import socket
import subprocess

import pytest

from conftest import ROOT
from prysm import config, engine
from prysm.engine import (MpegtsPipeline, RustWebRtcPipeline, StartError, WebRtcPipeline,
                          pipeline_class)


@pytest.fixture(autouse=True)
def tmp_logs(tmp_path, monkeypatch):
    monkeypatch.setattr(config, "LOG_DIR", str(tmp_path / "logs"))
    os.makedirs(config.LOG_DIR)


def test_pipeline_choice():
    assert pipeline_class("mpegts", "rust") is MpegtsPipeline
    assert pipeline_class("webrtc", "mediamtx") is WebRtcPipeline
    assert pipeline_class("webrtc", "rust") is RustWebRtcPipeline


def test_missing_binary_is_reported(tmp_path):
    p = RustWebRtcPipeline(str(tmp_path), "720p30", "/dev/dri/card1", "/dev/dri/renderD128", {})
    with pytest.raises(StartError, match="Rust engine not found"):
        p.start()


def test_command_lines(tmp_path, monkeypatch, free_port):
    (tmp_path / "bin").mkdir()
    (tmp_path / "bin" / "prysm-engine").write_text("")
    monkeypatch.setattr(config, "VIEWER_PORT", free_port)
    started = []
    monkeypatch.setattr(engine.ManagedProcess, "start_and_wait", lambda self, ready: started.append(self))
    monkeypatch.setattr(RustWebRtcPipeline, "_start_capture", lambda self: started.append(self.ffmpeg))
    p = RustWebRtcPipeline(str(tmp_path), "720p30", "/dev/dri/card1", "/dev/dri/renderD128", {})
    p.start()
    engine_cmd, ffmpeg_cmd = started[0].cmd, started[1].cmd
    assert engine_cmd[0].endswith("bin/prysm-engine")
    assert engine_cmd[engine_cmd.index("--port") + 1] == str(free_port)
    assert engine_cmd[engine_cmd.index("--stream") + 1] == "screen=5004"
    assert engine_cmd[engine_cmd.index("--viewer") + 1].endswith("server/viewer.html")
    assert ffmpeg_cmd[ffmpeg_cmd.index("-device") + 1] == "/dev/dri/card1"
    assert ffmpeg_cmd[ffmpeg_cmd.index("-bsf:v") + 1] == "dump_extra=freq=keyframe"
    assert ffmpeg_cmd[-1] == "rtp://127.0.0.1:5004?pkt_size=1200"
    assert [proc.log_name for proc in p.processes] == ["engine.log", "ffmpeg_webrtc.log"]


def test_sound_gets_its_own_rtp_output_and_engine_port(tmp_path, monkeypatch, free_port):
    (tmp_path / "bin").mkdir()
    (tmp_path / "bin" / "prysm-engine").write_text("")
    monkeypatch.setattr(config, "VIEWER_PORT", free_port)
    started = []
    monkeypatch.setattr(engine.ManagedProcess, "start_and_wait", lambda self, ready: started.append(self))
    monkeypatch.setattr(RustWebRtcPipeline, "_start_capture", lambda self: started.append(self.ffmpeg))
    p = RustWebRtcPipeline(str(tmp_path), "720p60", "/dev/dri/card1", "/dev/dri/renderD128", {}, audio=True)
    p.start()
    engine_cmd, ffmpeg_cmd = started[0].cmd, started[1].cmd
    assert engine_cmd[engine_cmd.index("--audio") + 1] == "screen=5002"
    # video output first (input 0), then the sound (input 1) as Opus on its own port
    v = ffmpeg_cmd.index("rtp://127.0.0.1:5004?pkt_size=1200")
    a = ffmpeg_cmd.index("rtp://127.0.0.1:5002?pkt_size=1200")
    assert ffmpeg_cmd[ffmpeg_cmd.index("-map") + 1] == "0:v" and v < a
    tail = ffmpeg_cmd[v + 1:]
    assert tail[tail.index("-map") + 1] == "1:a" and tail[tail.index("-c:a") + 1] == "libopus"


def test_live_quality_change_replaces_only_ffmpeg(tmp_path, monkeypatch, free_port):
    (tmp_path / "bin").mkdir()
    (tmp_path / "bin" / "prysm-engine").write_text("")
    monkeypatch.setattr(config, "VIEWER_PORT", free_port)
    monkeypatch.setattr(engine.ManagedProcess, "start_and_wait", lambda self, ready: None)
    monkeypatch.setattr(RustWebRtcPipeline, "_start_capture", lambda self: None)
    p = RustWebRtcPipeline(str(tmp_path), "720p60", "/dev/dri/card1", "/dev/dri/renderD128", {})
    p.start()
    engine_proc, old_ffmpeg = p.engine, p.ffmpeg
    assert p.change_quality("1080p60") is True
    assert p.engine is engine_proc and p.ffmpeg is not old_ffmpeg
    assert p.processes == [engine_proc, p.ffmpeg]
    cmd = p.ffmpeg.cmd
    assert cmd[cmd.index("-b:v") + 1] == "20000k"  # 1080p60's bitrate
    assert "rtp://127.0.0.1:5004?pkt_size=1200" in cmd


def test_per_player_adds_the_helper_and_its_flags(tmp_path, monkeypatch, free_port):
    (tmp_path / "bin").mkdir()
    (tmp_path / "bin" / "prysm-engine").write_text("")
    monkeypatch.setattr(config, "VIEWER_PORT", free_port)
    p = RustWebRtcPipeline(str(tmp_path), "720p30", "/dev/dri/card1", "/dev/dri/renderD129", {}, per_player=True)
    with pytest.raises(StartError, match="Per-player helper not found"):
        p.start()
    (tmp_path / "bin" / "prysm-pwcapture").write_text("")
    started = []
    monkeypatch.setattr(engine.ManagedProcess, "start_and_wait", lambda self, ready: started.append(self))
    monkeypatch.setattr(RustWebRtcPipeline, "_start_capture", lambda self: None)
    p.start()
    cmd = started[0].cmd
    assert "--per-player" in cmd
    assert cmd[cmd.index("--pwcapture") + 1].endswith("bin/prysm-pwcapture")
    assert cmd[cmd.index("--render") + 1] == "/dev/dri/renderD129"
    assert cmd[cmd.index("--player-base-port") + 1] == "5006"
    assert cmd[cmd.index("--log-dir") + 1] == config.LOG_DIR


def test_per_player_off_passes_no_player_flags(tmp_path, monkeypatch, free_port):
    (tmp_path / "bin").mkdir()
    (tmp_path / "bin" / "prysm-engine").write_text("")
    monkeypatch.setattr(config, "VIEWER_PORT", free_port)
    started = []
    monkeypatch.setattr(engine.ManagedProcess, "start_and_wait", lambda self, ready: started.append(self))
    monkeypatch.setattr(RustWebRtcPipeline, "_start_capture", lambda self: None)
    RustWebRtcPipeline(str(tmp_path), "720p30", "c", "r", {}).start()
    assert "--per-player" not in started[0].cmd


def test_players_are_counted_from_engine_streams(monkeypatch):
    p = RustWebRtcPipeline("/plugin", "720p30", "c", "r", {})
    monkeypatch.setattr(RustWebRtcPipeline, "_engine_stats", staticmethod(lambda: {
        "capture_alive": True, "streams": {"screen": {}, "p1": {}, "p2": {}}}))
    p.ffmpeg = Alive(True)
    assert p.stats()["players"] == 2


class Alive:
    def __init__(self, alive):
        self.alive = alive


def test_stats_need_both_ffmpeg_and_the_engine(monkeypatch):
    p = RustWebRtcPipeline("/plugin", "720p30", "c", "r", {})
    monkeypatch.setattr(RustWebRtcPipeline, "_engine_stats",
                        staticmethod(lambda: {"clients": 2, "total_bytes": 99, "capture_alive": True}))
    p.ffmpeg = Alive(True)
    assert p.stats() == {"clients": 2, "total_bytes": 99, "capture_alive": True, "players": 0}
    p.ffmpeg = Alive(False)
    assert p.stats()["capture_alive"] is False


# ── With the real binary ──

def find_engine_binary():
    for path in (os.environ.get("PRYSM_ENGINE_BIN", ""),
                 ROOT / "backend" / "target" / "debug" / "prysm-engine",
                 ROOT / "backend" / "target" / "release" / "prysm-engine"):
        if path and os.path.isfile(path):
            return str(path)
    return None


def has_libx264():
    if not shutil.which("ffmpeg"):
        return False
    out = subprocess.run(["ffmpeg", "-hide_banner", "-encoders"], capture_output=True, text=True).stdout
    return "libx264" in out


def free_udp_port():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@pytest.mark.skipif(not find_engine_binary() or not has_libx264(),
                    reason="needs backend/target/*/prysm-engine (or PRYSM_ENGINE_BIN) and ffmpeg with libx264")
def test_real_engine_receives_ffmpeg_and_recovers(tmp_path, monkeypatch, free_port):
    (tmp_path / "bin").mkdir()
    (tmp_path / "server").mkdir()
    os.symlink(find_engine_binary(), tmp_path / "bin" / "prysm-engine")
    os.symlink(ROOT / "server" / "viewer.html", tmp_path / "server" / "viewer.html")
    monkeypatch.setattr(config, "VIEWER_PORT", free_port)
    monkeypatch.setattr(config, "RUST_RTP_PORTS", {"screen": free_udp_port()})
    monkeypatch.setattr(config, "RUST_WEBRTC_UDP_PORT", free_udp_port())
    # No kmsgrab/VAAPI here: same stream shape from a test pattern.
    monkeypatch.setattr(engine, "capture_encode_args", lambda q, c, r, audio=False: [
        "-re", "-f", "lavfi", "-i", "testsrc2=size=640x400:rate=30", "-c:v", "libx264",
        "-profile:v", "high", "-preset", "ultrafast", "-tune", "zerolatency", "-bf", "0",
        "-g", "30", "-pix_fmt", "yuv420p"])
    p = RustWebRtcPipeline(str(tmp_path), "720p30", "c", "r", dict(os.environ))
    try:
        p.start()  # waits until the engine reports "screen" ready
        assert p.stats()["capture_alive"] is True
        old = p.ffmpeg.proc.pid
        p.ffmpeg.proc.kill()
        p.ffmpeg.proc.wait()
        assert p.dead() == [p.ffmpeg]
        assert p.recover() is True and p.ffmpeg.proc.pid != old
        assert p.engine.alive
    finally:
        p.stop()
    assert p.dead() == p.processes
