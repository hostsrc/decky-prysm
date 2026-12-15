"""server/stream_server.py on a real local port, with a fake MediaMTX behind it."""

import http.client
import json
import queue
import re
import socket
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest
from conftest import ROOT

import stream_server
from prysm import config

PATHS = {"items": [
    {"name": "p2", "ready": True, "readers": [{}]},
    {"name": "screen", "ready": True, "readers": []},
    {"name": "p1", "ready": False},
    {"name": "other", "ready": True},
]}


class FakeMediaMTX(BaseHTTPRequestHandler):
    """Answers like MediaMTX's API (/v3/paths/list) and WebRTC server (WHEP)."""
    requests = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        self.requests.append(("GET", self.path, b""))
        self._reply(200, json.dumps(PATHS).encode(), "application/json")

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.requests.append(("POST", self.path, body))
        name = self.path.split("/")[1]
        self._reply(201, b"v=0 answer", "application/sdp", {"Location": f"/{name}/whep/abc-123"})

    def do_DELETE(self):
        self.requests.append(("DELETE", self.path, b""))
        self._reply(200, b"", "text/plain")

    def _reply(self, status, body, content_type, headers=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)


def serve(server):
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


@pytest.fixture
def mediamtx(monkeypatch):
    FakeMediaMTX.requests = []
    fake = serve(ThreadingHTTPServer(("127.0.0.1", 0), FakeMediaMTX))
    url = f"http://127.0.0.1:{fake.server_address[1]}"
    monkeypatch.setattr(config, "MEDIAMTX_API", url)
    monkeypatch.setattr(config, "MEDIAMTX_WEBRTC", url)
    yield FakeMediaMTX.requests
    fake.shutdown()


@pytest.fixture
def webrtc_server(free_port):
    server = serve(stream_server.PrysmServer(free_port, "webrtc"))
    yield free_port
    server.shutdown()
    server.server_close()


def request(port, method, path, body=None, headers=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    conn.request(method, path, body=body, headers=headers or {})
    resp = conn.getresponse()
    return resp.status, dict(resp.getheaders()), resp.read()


def test_streams_lists_known_names_screen_first(mediamtx, webrtc_server):
    status, _, body = request(webrtc_server, "GET", "/api/streams")
    assert status == 200
    assert json.loads(body)["streams"] == [
        {"name": "screen", "label": "Screen", "ready": True, "viewers": 0},
        {"name": "p1", "label": "Player 1", "ready": False, "viewers": 0},
        {"name": "p2", "label": "Player 2", "ready": True, "viewers": 1},
    ]


def test_whep_offer_is_relayed_and_session_url_rewritten(mediamtx, webrtc_server):
    status, headers, body = request(webrtc_server, "POST", "/whep/p2", b"v=0 offer",
                                    {"Content-Type": "application/sdp"})
    assert (status, body) == (201, b"v=0 answer")
    assert headers["Location"] == "/whep-session/p2/whep/abc-123"
    assert mediamtx[-1] == ("POST", "/p2/whep", b"v=0 offer")

    status, _, _ = request(webrtc_server, "DELETE", headers["Location"])
    assert status == 200
    assert mediamtx[-1] == ("DELETE", "/p2/whep/abc-123", b"")


@pytest.mark.parametrize("method,path,body,expected", [
    ("POST", "/whep/p9", b"x", 404),
    ("POST", "/whep/../v3/paths/list", b"x", 404),
    ("POST", "/whep/screen", b"", 400),
    ("POST", "/whep/screen", b"x" * (stream_server.MAX_SDP_BYTES + 1), 400),
    ("DELETE", "/whep-session/screen/whep/..%2F..%2Fx", None, 404),
    ("GET", "/stream", None, 404),
])
def test_relay_rejects_anything_else(mediamtx, webrtc_server, method, path, body, expected):
    assert request(webrtc_server, method, path, body)[0] == expected
    assert all(r[0] == "GET" for r in mediamtx)  # nothing reached MediaMTX's WHEP side


def test_webrtc_viewer_page_is_served(webrtc_server):
    status, headers, body = request(webrtc_server, "GET", "/")
    assert status == 200 and headers["Content-Type"].startswith("text/html")
    assert b"/api/streams" in body


def test_mediamtx_down_gives_502(webrtc_server, monkeypatch):
    monkeypatch.setattr(config, "MEDIAMTX_API", "http://127.0.0.1:1")
    status, _, body = request(webrtc_server, "GET", "/api/streams")
    assert status == 502 and json.loads(body)["streams"] == []


# ── MPEG-TS ──

def test_slow_viewer_loses_oldest_chunks_not_newest():
    b = stream_server.Broadcaster("720p30", "c", "r")
    q = b.subscribe()
    for i in range(stream_server.CLIENT_QUEUE_CHUNKS + 5):
        b.publish(bytes([i]))
    received = [q.get_nowait() for _ in range(q.qsize())]
    assert len(received) == stream_server.CLIENT_QUEUE_CHUNKS
    assert received[0] == bytes([5]) and received[-1] == bytes([stream_server.CLIENT_QUEUE_CHUNKS + 4])
    b.unsubscribe(q)
    assert b.client_count == 0


def test_mpegts_stream_and_stats(free_port):
    broadcaster = stream_server.Broadcaster("720p30", "c", "r")
    server = serve(stream_server.PrysmServer(free_port, "mpegts", broadcaster))
    try:
        conn = http.client.HTTPConnection("127.0.0.1", free_port, timeout=5)
        conn.request("GET", "/stream")
        resp = conn.getresponse()
        assert resp.status == 200 and resp.getheader("Content-Type") == "video/mp2t"
        assert engine_wait(lambda: broadcaster.client_count == 1)
        stats = json.loads(request(free_port, "GET", "/stats")[2])
        assert stats == {"clients": 1, "total_bytes": 0, "ffmpeg_alive": False}
        broadcaster.publish(b"junk\x47" + b"\x00" * 187)
        assert resp.read(188) == b"\x47" + b"\x00" * 187  # starts at the sync byte
        assert request(free_port, "GET", "/anything")[2].startswith(b"<!DOCTYPE html>")
    finally:
        server.shutdown()
        server.server_close()


def test_bind_does_not_wait_for_a_host_name_lookup(free_port, monkeypatch):
    # On SteamOS socket.getfqdn("0.0.0.0") took 5.0 s, the plugin's whole
    # readiness timeout, so every MPEG-TS start failed.
    def lookup(*_):
        raise AssertionError("PrysmServer must not resolve its host name")

    monkeypatch.setattr(socket, "getfqdn", lookup)
    server = stream_server.PrysmServer(free_port, "webrtc")
    try:
        assert server.server_port == free_port
    finally:
        server.server_close()


def test_mpegts_player_script_is_served_locally(free_port):
    # The viewer used to load mpegts.js from a CDN, so it never played on a
    # network without internet access.
    server = serve(stream_server.PrysmServer(free_port, "mpegts", stream_server.Broadcaster("720p60", "c", "r")))
    try:
        conn = http.client.HTTPConnection("127.0.0.1", free_port, timeout=5)
        conn.request("GET", "/mpegts.js")
        resp = conn.getresponse()
        body = resp.read()
        assert resp.status == 200 and resp.getheader("Content-Type").startswith("application/javascript")
        assert b'"1.8.0"' in body and len(body) > 200_000
    finally:
        server.shutdown()
        server.server_close()


def test_mpegts_broadcaster_asks_for_1s_keyframes():
    cmd = stream_server.Broadcaster("720p60", "c", "r").cmd
    assert cmd[cmd.index("-g") + 1] == "60"


def test_mpegts_with_sound_maps_aac():
    cmd = stream_server.Broadcaster("720p60", "c", "r", audio=True).cmd
    assert cmd[cmd.index("-c:a") + 1] == "aac"
    assert ["-map", "0:v", "-map", "1:a"] == cmd[cmd.index("-map"):cmd.index("-map") + 4]
    assert "-c:a" not in stream_server.Broadcaster("720p60", "c", "r").cmd


def test_audio_flag_reaches_the_broadcaster():
    assert stream_server.parse_args(["--audio"]).audio is True
    assert stream_server.parse_args([]).audio is False


def test_clean_viewer_link_works_in_both_modes(free_port):
    # "/?clean" (the OBS link) must reach the viewer page, not a 404.
    server = serve(stream_server.PrysmServer(free_port, "webrtc"))
    try:
        status, _, body = request(free_port, "GET", "/?clean")
        assert status == 200 and b"<!DOCTYPE html>" in body
    finally:
        server.shutdown()
        server.server_close()


def test_viewer_pages_have_a_clean_mode():
    for page in ("viewer.html", "mpegts_viewer.html"):
        html = (ROOT / "server" / page).read_text()
        assert "body.clean" in html and 'has("clean")' in html.replace("'", '"'), page
        for option in ('OPTS.get("fit")', 'OPTS.get("pos")', 'OPTS.get("bg")', 'OPTS.has("muted")', 'OPTS.has("fill")'):
            assert option in html.replace("'", '"'), (page, option)
        assert "object-fit:var(--fit,contain)" in html, page


def test_viewer_pages_load_no_scripts_from_the_internet():
    for page in ("mpegts_viewer.html", "viewer.html"):
        html = (ROOT / "server" / page).read_text()
        assert not re.search(r'<script[^>]+src="https?://', html), page


def engine_wait(check):
    from prysm.engine import wait_until
    return wait_until(check, 3, 0.02)


def test_args_default_to_mpegts_on_the_viewer_port():
    args = stream_server.parse_args([])
    assert (args.mode, args.port, args.quality) == ("mpegts", config.VIEWER_PORT, config.DEFAULT_QUALITY)
    with pytest.raises(SystemExit):
        stream_server.parse_args(["--mode", "hls"])


def test_queue_get_times_out_quietly():
    q = stream_server.Broadcaster("720p30", "c", "r").subscribe()
    with pytest.raises(queue.Empty):
        q.get(timeout=0.01)
