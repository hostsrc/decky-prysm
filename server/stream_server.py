#!/usr/bin/env python3
"""Prysm's HTTP server on :7770. Runs as its own process, started by
py_modules/prysm/engine.py (or by hand for testing).

--mode mpegts (default)
    Runs FFmpeg (kmsgrab → VAAPI H.264 → MPEG-TS), restarts it whenever it
    exits, and copies its output to every browser on /stream.
    /       mpegts_viewer.html (plays /stream with mpegts.js)
    /stats  {"clients", "total_bytes", "ffmpeg_alive"}

--mode webrtc
    No FFmpeg here: the engine runs it next to MediaMTX. This only gives
    viewers one address for the page and the WebRTC signalling.
    /                       viewer.html (multi-stream viewer)
    /api/streams            MediaMTX's streams (screen, p1..p8), Screen first
    POST /whep/<name>       WHEP offer → MediaMTX, answer back
    DELETE /whep-session/…  closes that WHEP session in MediaMTX
"""

from __future__ import annotations

import argparse
import http.client
import json
import os
import queue
import re
import socketserver
import subprocess
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "py_modules"))  # shared code, as in main.py

from prysm import config  # noqa: E402
from prysm.capture import audio_output_args, capture_encode_args  # noqa: E402

MPEGTS_VIEWER_FILE = os.path.join(HERE, "mpegts_viewer.html")
WEBRTC_VIEWER_FILE = os.path.join(HERE, "viewer.html")
# Bundled so the MPEG-TS viewer also plays on a network without internet access.
MPEGTS_JS_FILE = os.path.join(HERE, "vendor", "mpegts.js")
FFMPEG_LOG = config.log_path("ffmpeg.log")

TS_CHUNK = 188 * 32           # 32 MPEG-TS packets per read
CLIENT_QUEUE_CHUNKS = 100     # about 600 KB per viewer; a slow viewer loses the oldest data
MAX_SDP_BYTES = 64 * 1024

WHEP_PATH = re.compile(rf"^/whep/{config.STREAM_NAME}$")
WHEP_SESSION_LOCATION = re.compile(rf"^/?({config.STREAM_NAME}/whep/[A-Za-z0-9_-]+)$")
WHEP_SESSION_PATH = re.compile(rf"^/whep-session/({config.STREAM_NAME}/whep/[A-Za-z0-9_-]+)$")


# ── MPEG-TS: FFmpeg → every connected browser ────────────────────────────────

class Broadcaster:
    """Runs FFmpeg and hands each chunk of its MPEG-TS output to every client queue."""

    def __init__(self, quality: str, card: str, render: str, audio: bool = False) -> None:
        sound = ["-map", "0:v", "-map", "1:a", *audio_output_args("aac")] if audio else []
        self.cmd = [
            "ffmpeg", "-y", "-hide_banner", "-loglevel", "warning",
            *capture_encode_args(quality, card, render, keyframe_s=1, audio=audio),  # mpegts.js needs 1 s
            *sound,
            "-f", "mpegts", "-muxdelay", "0", "-muxpreload", "0", "-flush_packets", "1",
            "pipe:1",
        ]
        self.proc: subprocess.Popen | None = None
        self.total_bytes = 0
        self._clients: set[queue.Queue] = set()
        self._lock = threading.Lock()

    @property
    def ffmpeg_alive(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    @property
    def client_count(self) -> int:
        with self._lock:
            return len(self._clients)

    def subscribe(self) -> queue.Queue:
        q: queue.Queue = queue.Queue(maxsize=CLIENT_QUEUE_CHUNKS)
        with self._lock:
            self._clients.add(q)
        return q

    def unsubscribe(self, q: queue.Queue) -> None:
        with self._lock:
            self._clients.discard(q)

    def publish(self, chunk: bytes) -> None:
        self.total_bytes += len(chunk)
        with self._lock:
            clients = list(self._clients)
        for q in clients:
            try:
                q.put_nowait(chunk)
            except queue.Full:  # slow viewer: drop its oldest chunk, keep it live
                try:
                    q.get_nowait()
                    q.put_nowait(chunk)
                except (queue.Empty, queue.Full):
                    pass

    def run_forever(self) -> None:
        restarts = 0
        while True:
            started = time.monotonic()
            print(f"[ffmpeg] {' '.join(self.cmd)}")
            os.makedirs(os.path.dirname(FFMPEG_LOG), exist_ok=True)
            with open(FFMPEG_LOG, "a") as log:  # FFmpeg keeps its own copy of the fd
                self.proc = subprocess.Popen(self.cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=log)
            while chunk := self.proc.stdout.read(TS_CHUNK):
                self.publish(chunk)
            restarts += 1
            print(f"[ffmpeg] Exited ({self.proc.wait()}), restart #{restarts}")
            # A quick restart recovers from Gamescope changing the framebuffer
            # format. If FFmpeg cannot start at all (wrong device, no VAAPI
            # H.264), back off instead of spinning and filling the log in /tmp.
            time.sleep(0.5 if time.monotonic() - started > 5 else 5)

    def stop(self) -> None:
        if self.ffmpeg_alive:
            self.proc.terminate()


# ── WebRTC: talk to MediaMTX on localhost ────────────────────────────────────

def mediamtx_request(method: str, url: str, body: bytes | None = None,
                     headers: dict | None = None) -> tuple[int, dict, bytes]:
    """Returns (status, headers, body); 502 if MediaMTX is not reachable."""
    parts = urllib.parse.urlsplit(url)
    conn = http.client.HTTPConnection(parts.hostname, parts.port, timeout=5)
    try:
        conn.request(method, parts.path, body=body, headers=headers or {})
        resp = conn.getresponse()
        return resp.status, dict(resp.getheaders()), resp.read()
    except OSError as e:
        return 502, {}, f"MediaMTX unreachable: {e}".encode()
    finally:
        conn.close()


def stream_label(name: str) -> str:
    return "Screen" if name == "screen" else f"Player {name[1:]}"


def summarize_paths(items: list[dict]) -> list[dict]:
    """MediaMTX /v3/paths/list items → the streams the viewer can show, Screen first."""
    streams = [
        {
            "name": item["name"],
            "label": stream_label(item["name"]),
            "ready": bool(item.get("ready")),
            "viewers": len(item.get("readers") or []),
        }
        for item in items
        if re.fullmatch(config.STREAM_NAME, item.get("name", ""))
    ]
    return sorted(streams, key=lambda s: (s["name"] != "screen", s["name"]))


# ── HTTP ─────────────────────────────────────────────────────────────────────

class PrysmServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, port: int, mode: str, broadcaster: Broadcaster | None = None) -> None:
        super().__init__(("0.0.0.0", port), Handler)
        self.mode = mode
        self.broadcaster = broadcaster

    def server_bind(self) -> None:
        # HTTPServer.server_bind also sets server_name from socket.getfqdn(), a
        # reverse DNS lookup that takes 5 s on SteamOS before the port listens,
        # as long as the plugin waits for it. Nothing here reads server_name.
        socketserver.TCPServer.server_bind(self)
        self.server_name = "prysm"
        self.server_port = self.server_address[1]


class Handler(BaseHTTPRequestHandler):
    server: PrysmServer

    def log_message(self, fmt, *args):  # quiet: one line per request would fill /tmp
        pass

    # Routing

    def do_GET(self):
        routes = {
            "webrtc": {"/": self.serve_webrtc_viewer, "/index.html": self.serve_webrtc_viewer,
                       "/api/streams": self.serve_streams},
            "mpegts": {"/stream": self.serve_stream, "/stats": self.serve_stats,
                       "/mpegts.js": self.serve_player_script},
        }[self.server.mode]
        handler = routes.get(urllib.parse.urlsplit(self.path).path)  # "/?clean" is "/"
        if handler:
            handler()
        elif self.server.mode == "mpegts":
            self.serve_file(MPEGTS_VIEWER_FILE)  # any other path shows the player
        else:
            self.send_json(404, {"error": "not found"})

    def do_POST(self):
        m = WHEP_PATH.match(self.path)
        if self.server.mode != "webrtc" or not m:
            return self.send_json(404, {"error": "not found"})
        length = int(self.headers.get("Content-Length") or 0)
        if length <= 0 or length > MAX_SDP_BYTES:
            return self.send_json(400, {"error": "bad offer"})
        status, headers, body = mediamtx_request(
            "POST", f"{config.MEDIAMTX_WEBRTC}/{m.group(1)}/whep",
            self.rfile.read(length), {"Content-Type": "application/sdp"})
        extra = {}
        session = WHEP_SESSION_LOCATION.match(headers.get("Location", ""))
        if session:  # MediaMTX's /<name>/whep/<id> → our relay path, for DELETE
            extra["Location"] = f"/whep-session/{session.group(1)}"
        self.send_bytes(status, body, headers.get("Content-Type", "application/sdp"), extra)

    def do_DELETE(self):
        m = WHEP_SESSION_PATH.match(self.path)
        if self.server.mode != "webrtc" or not m:
            return self.send_json(404, {"error": "not found"})
        status, _, body = mediamtx_request("DELETE", f"{config.MEDIAMTX_WEBRTC}/{m.group(1)}")
        self.send_bytes(status, body, "text/plain")

    # MPEG-TS mode

    def serve_stream(self):
        self.send_response(200)
        self.send_header("Content-Type", "video/mp2t")
        self.send_header("Cache-Control", "no-cache, no-store")
        self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()
        broadcaster = self.server.broadcaster
        q = broadcaster.subscribe()
        print(f"[http] +client ({broadcaster.client_count} total)")
        synced = False
        try:
            while True:
                try:
                    chunk = q.get(timeout=5)
                except queue.Empty:
                    continue  # FFmpeg is restarting; keep the connection
                if not synced:  # start at an MPEG-TS sync byte
                    idx = chunk.find(b"\x47")
                    if idx < 0:
                        continue
                    chunk, synced = chunk[idx:], True
                self.wfile.write(chunk)
                self.wfile.flush()
        except OSError:  # viewer closed the page
            pass
        finally:
            broadcaster.unsubscribe(q)
            print(f"[http] -client ({broadcaster.client_count} total)")

    def serve_stats(self):
        b = self.server.broadcaster
        self.send_json(200, {"clients": b.client_count, "total_bytes": b.total_bytes,
                             "ffmpeg_alive": b.ffmpeg_alive},
                       {"Access-Control-Allow-Origin": "*"})

    # WebRTC mode

    def serve_webrtc_viewer(self):
        self.serve_file(WEBRTC_VIEWER_FILE)

    def serve_streams(self):
        status, _, body = mediamtx_request("GET", f"{config.MEDIAMTX_API}/v3/paths/list")
        if status != 200:
            return self.send_json(502, {"error": "MediaMTX API unavailable", "streams": []})
        try:
            items = json.loads(body).get("items", [])
        except ValueError:
            items = []
        self.send_json(200, {"streams": summarize_paths(items)})

    # Helpers

    def serve_player_script(self):
        self.serve_file(MPEGTS_JS_FILE, "application/javascript; charset=utf-8", "max-age=86400")

    def serve_file(self, path: str, content_type: str = "text/html; charset=utf-8", cache: str = "no-cache"):
        try:
            with open(path, "rb") as f:
                body = f.read()
        except OSError:
            return self.send_json(500, {"error": f"{os.path.basename(path)} missing"})
        self.send_bytes(200, body, content_type, {"Cache-Control": cache})

    def send_json(self, status: int, obj: dict, extra_headers: dict | None = None):
        self.send_bytes(status, json.dumps(obj).encode(), "application/json", extra_headers)

    def send_bytes(self, status: int, body: bytes, content_type: str, extra_headers: dict | None = None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        for key, value in (extra_headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(body)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--mode", choices=config.STREAM_METHODS, default="mpegts")
    parser.add_argument("--port", type=int, default=config.VIEWER_PORT)
    parser.add_argument("--quality", default=config.DEFAULT_QUALITY)
    parser.add_argument("--card", default="/dev/dri/card0", help="DRM card for kmsgrab (mpegts)")
    parser.add_argument("--render", default="/dev/dri/renderD128", help="VAAPI render node (mpegts)")
    parser.add_argument("--audio", action="store_true", help="include the device's sound (mpegts)")
    return parser.parse_args(argv)


def main() -> None:
    args = parse_args()
    broadcaster = None
    if args.mode == "mpegts":
        broadcaster = Broadcaster(args.quality, args.card, args.render, audio=args.audio)
        threading.Thread(target=broadcaster.run_forever, daemon=True).start()
    print(f"[prysm] ▲ {args.mode} on :{args.port}, viewer http://{config.local_ip()}:{args.port}/")
    server = PrysmServer(args.port, args.mode, broadcaster)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        if broadcaster:
            broadcaster.stop()
        server.server_close()


if __name__ == "__main__":
    main()
