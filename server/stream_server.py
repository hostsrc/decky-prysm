#!/usr/bin/env python3
"""
Prysm Stream Server - kmsgrab → VAAPI H.264 → MPEG-TS → HTTP → mpegts.js

Dead simple. No WebRTC. No PipeWire portal. No Rust.
Just FFmpeg piping MPEG-TS to an HTTP server.
"""

import http.client
import json
import os
import re
import signal
import urllib.parse
import socket
import subprocess
import sys
import threading
import time
from http.server import HTTPServer, BaseHTTPRequestHandler
from socketserver import ThreadingMixIn


class ThreadedHTTPServer(ThreadingMixIn, HTTPServer):
    daemon_threads = True

PORT = 7770
QUALITY = "720p30"
DRM_CARD = "/dev/dri/card0"
RENDER_NODE = "/dev/dri/renderD128"
FFMPEG_LOG = "/tmp/prysm/ffmpeg.log"

# --mode webrtc: no FFmpeg here. Serve the multi-stream viewer and relay WHEP
# (WebRTC signalling) to MediaMTX, so viewers only ever talk to this port.
MODE = "mpegts"
MEDIAMTX_API = "http://127.0.0.1:9997"
MEDIAMTX_WEBRTC = "http://127.0.0.1:8889"
MULTI_VIEWER_FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "viewer.html")
MAX_SDP_BYTES = 64 * 1024
STREAM_NAME = r"(screen|p[1-8])"  # same names mediamtx.yml accepts
WHEP_PATH = re.compile(rf"^/whep/{STREAM_NAME}$")
WHEP_SESSION_LOCATION = re.compile(rf"^/?({STREAM_NAME}/whep/[A-Za-z0-9_-]+)$")
WHEP_SESSION_PATH = re.compile(rf"^/whep-session/({STREAM_NAME}/whep/[A-Za-z0-9_-]+)$")


def mediamtx_request(method, url, body=None, headers=None):
    """Call MediaMTX on localhost. Returns (status, headers, body); 502 if it is down."""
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


def stream_label(name):
    return "Screen" if name == "screen" else f"Player {name[1:]}"


def summarize_paths(items):
    """MediaMTX /v3/paths/list items → the streams the viewer can show, Screen first."""
    streams = []
    for item in items:
        name = item.get("name", "")
        if not re.fullmatch(STREAM_NAME, name):
            continue
        streams.append({
            "name": name,
            "label": stream_label(name),
            "ready": bool(item.get("ready")),
            "viewers": len(item.get("readers") or []),
        })
    return sorted(streams, key=lambda s: (s["name"] != "screen", s["name"]))

# name: (max output height or None for the screen's own size, fps, bitrate kbps)
PRESETS = {
    "480p30":   (480, 30, 2500),
    "720p30":   (720, 30, 5000),
    "720p60":   (720, 60, 8000),
    "1080p30":  (1080, 30, 8000),
    "1080p60":  (1080, 60, 12000),
    "1440p60":  (1440, 60, 20000),
    "native60": (None, 60, 30000),
}
DEFAULT_QUALITY = "720p30"


def scale_filter(height):
    """kmsgrab frame → VAAPI NV12, keeping the screen's aspect ratio.

    The width follows the height (-2 = keep aspect, even number for H.264), so
    a 16:10 Steam Deck stays 16:10 and a 16:9 TV stays 16:9. min(ih, height)
    never upscales: 1080p on an 800p Deck stays 800p.
    """
    size = "" if height is None else f"w=-2:h=min(ih\\,{height}):"
    return f"hwmap=derive_device=vaapi,scale_vaapi={size}format=nv12"


def capture_encode_args(quality, card, render):
    """kmsgrab capture + VAAPI H.264 encode arguments, without the output.

    Shared by the MPEG-TS server here and the WebRTC path in main.py.
    """
    height, fps, br = PRESETS.get(quality, PRESETS[DEFAULT_QUALITY])
    return [
        "-fflags", "nobuffer",
        "-flags", "low_delay",
        "-device", card,
        "-framerate", str(fps),
        "-f", "kmsgrab", "-i", "-",
        "-vaapi_device", render,
        "-vf", scale_filter(height),
        "-c:v", "h264_vaapi",
        "-b:v", f"{br}k", "-maxrate", f"{br}k",
        "-bufsize", f"{br // 2}k",
        "-g", str(fps), "-bf", "0",
    ]

VIEWER_HTML = r"""<!DOCTYPE html>
<html><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Prysm</title>
<style>
*{margin:0;padding:0;box-sizing:border-box}
body{background:#0a0a12;color:#e8e8f0;font-family:system-ui;overflow:hidden;height:100vh}
video{width:100vw;height:100vh;object-fit:contain;background:#000}
.bar{position:fixed;top:0;left:0;right:0;padding:10px 16px;background:linear-gradient(to bottom,rgba(0,0,0,.8),transparent);display:flex;justify-content:space-between;align-items:center;z-index:10;opacity:0;transition:opacity .3s}
body:hover .bar{opacity:1}
.logo{font-weight:800;font-size:1rem;background:linear-gradient(135deg,#a855f7,#3b82f6);-webkit-background-clip:text;-webkit-text-fill-color:transparent}
.pill{font-size:.78rem;padding:4px 10px;border-radius:12px;background:rgba(255,255,255,.06);border:1px solid rgba(255,255,255,.08)}
.d{display:inline-block;width:6px;height:6px;border-radius:50%;margin-right:6px;animation:p 2s infinite}
.d.on{background:#22c55e;box-shadow:0 0 6px rgba(34,197,94,.6)}
.d.off{background:#ef4444;box-shadow:0 0 6px rgba(239,68,68,.4);animation:none}
@keyframes p{0%,100%{opacity:1}50%{opacity:.5}}
.btns{position:fixed;bottom:0;left:0;right:0;display:flex;justify-content:center;gap:10px;padding:14px;background:linear-gradient(to top,rgba(0,0,0,.8),transparent);opacity:0;transition:opacity .3s;z-index:10}
body:hover .btns{opacity:1}
.btn{padding:8px 16px;border:1px solid rgba(255,255,255,.1);border-radius:8px;background:rgba(255,255,255,.07);color:#e8e8f0;font-size:.82rem;font-weight:600;cursor:pointer}
.btn:hover{background:rgba(255,255,255,.12)}
.dbg{position:fixed;bottom:50px;right:12px;z-index:20;font-size:.7rem;font-family:'SF Mono',monospace;color:rgba(255,255,255,.5);text-align:right;pointer-events:none;line-height:1.5}
.dbg.show{color:rgba(255,255,255,.85);background:rgba(0,0,0,.6);padding:8px 10px;border-radius:8px;border:1px solid rgba(255,255,255,.08);pointer-events:auto}
.dbg-toggle{position:fixed;bottom:14px;right:12px;z-index:20;padding:6px 12px;border:1px solid rgba(255,255,255,.1);border-radius:8px;background:rgba(255,255,255,.05);color:rgba(255,255,255,.4);font-size:.7rem;cursor:pointer}
.dbg-toggle:hover{color:rgba(255,255,255,.7);background:rgba(255,255,255,.1)}
</style>
</head><body>
<div class="bar">
<span class="logo">PRYSM</span>
<span class="pill"><span class="d off" id="dot"></span><span id="st">Connecting...</span></span>
</div>
<video id="v" autoplay muted playsinline></video>
<div class="btns">
<button class="btn" onclick="v.muted=!v.muted;this.textContent=v.muted?'Unmute':'Mute'">Unmute</button>
<button class="btn" onclick="document.fullscreenElement?document.exitFullscreen():document.documentElement.requestFullscreen()">Fullscreen</button>
</div>
<div class="dbg" id="dbg"></div>
<button class="dbg-toggle" onclick="toggleDbg()">Stats</button>
<script src="https://cdn.jsdelivr.net/npm/mpegts.js@1.8.0/dist/mpegts.js"></script>
<script>
const v=document.getElementById('v'),st=document.getElementById('st'),dot=document.getElementById('dot'),dbg=document.getElementById('dbg');
let dbgOn=false,player=null,startTime=Date.now(),bytesRecv=0;

function toggleDbg(){dbgOn=!dbgOn;dbg.className=dbgOn?'dbg show':'dbg'}

function fmt(n){return n>1e6?(n/1e6).toFixed(1)+'MB':n>1e3?(n/1e3).toFixed(0)+'KB':n+'B'}

function updateStats(){
if(!dbgOn)return;
let lines=[];
const up=((Date.now()-startTime)/1000).toFixed(0);
lines.push('uptime: '+up+'s');

// Server stats
fetch(location.origin+'/stats').then(r=>r.json()).then(s=>{
lines.push('server: '+(s.ffmpeg_alive?'capturing':'FFmpeg dead'));
lines.push('clients: '+s.clients);
lines.push('total: '+fmt(s.total_bytes));

// Player stats
if(player&&player.statisticsInfo){
const si=player.statisticsInfo;
lines.push('---');
lines.push('speed: '+(si.speed||0).toFixed(0)+' KB/s');
lines.push('dropped: '+(si.droppedFrames||0));
lines.push('decoded: '+(si.decodedFrames||0));
if(v.buffered&&v.buffered.length>0){
const buf=v.buffered.end(v.buffered.length-1)-v.currentTime;
lines.push('buffer: '+buf.toFixed(2)+'s');
}
if(v.videoWidth)lines.push('res: '+v.videoWidth+'x'+v.videoHeight);
}
dbg.innerHTML=lines.join('<br>');
}).catch(()=>{dbg.innerHTML='stats error'});
}

setInterval(updateStats,1000);

function go(){
if(!mpegts.getFeatureList().mseLivePlayback){st.textContent='MSE not supported';return}
player=mpegts.createPlayer({type:'mpegts',isLive:true,url:location.origin+'/stream'},{
enableWorker:true,liveBufferLatencyChasing:true,
liveBufferLatencyMaxLatency:1.5,liveBufferLatencyMinRemain:0.5,
liveSync:true,liveSyncMaxLatency:1.2,liveSyncTargetLatency:0.8,
liveSyncPlaybackRate:1.08,enableStashBuffer:false,stashInitialSize:384,
autoCleanupSourceBuffer:true,autoCleanupMaxBackwardDuration:1,
autoCleanupMinBackwardDuration:0.5});
player.attachMediaElement(v);player.load();
v.addEventListener('canplay',()=>{v.play();st.textContent='Live';dot.className='d on'});
player.on(mpegts.Events.ERROR,(e,d)=>{
st.textContent='Reconnecting...';dot.className='d off';
console.error('mpegts error:',e,d);
setTimeout(()=>{player.unload();player.load()},2000)});
player.on(mpegts.Events.STATISTICS_INFO,(s)=>{bytesRecv=s.totalBytes||0});
}
go();
v.addEventListener('click',()=>{v.muted=!v.muted});
</script></body></html>"""

# ── Globals ──
ffmpeg_proc = None
clients = []
clients_lock = threading.Lock()
total_bytes = 0


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass

    def do_GET(self):
        if MODE == "webrtc":
            if self.path == "/api/streams":
                self.serve_streams()
            elif self.path in ("/", "/index.html"):
                self.serve_multi_viewer()
            else:
                self.send_json(404, {"error": "not found"})
        elif self.path == "/stream":
            self.serve_stream()
        elif self.path == "/stats":
            self.serve_stats()
        else:
            self.serve_viewer()

    # ── WebRTC mode: multi-stream viewer + WHEP relay to MediaMTX ──

    def do_POST(self):
        m = WHEP_PATH.match(self.path)
        if MODE != "webrtc" or not m:
            return self.send_json(404, {"error": "not found"})
        length = int(self.headers.get("Content-Length") or 0)
        if length <= 0 or length > MAX_SDP_BYTES:
            return self.send_json(400, {"error": "bad offer"})
        offer = self.rfile.read(length)
        status, headers, body = mediamtx_request(
            "POST", f"{MEDIAMTX_WEBRTC}/{m.group(1)}/whep", offer, {"Content-Type": "application/sdp"})
        extra = {}
        location = headers.get("Location", "")
        session = WHEP_SESSION_LOCATION.match(location)
        if session:  # /<name>/whep/<secret> → our relay path for DELETE
            extra["Location"] = f"/whep-session/{session.group(1)}"
        self.send_bytes(status, body, headers.get("Content-Type", "application/sdp"), extra)

    def do_DELETE(self):
        m = WHEP_SESSION_PATH.match(self.path)
        if MODE != "webrtc" or not m:
            return self.send_json(404, {"error": "not found"})
        status, _, body = mediamtx_request("DELETE", f"{MEDIAMTX_WEBRTC}/{m.group(1)}")
        self.send_bytes(status, body, "text/plain")

    def serve_multi_viewer(self):
        try:
            with open(MULTI_VIEWER_FILE, "rb") as f:
                body = f.read()
        except OSError:
            return self.send_json(500, {"error": "viewer.html missing"})
        self.send_bytes(200, body, "text/html; charset=utf-8", {"Cache-Control": "no-cache"})

    def serve_streams(self):
        status, _, body = mediamtx_request("GET", f"{MEDIAMTX_API}/v3/paths/list")
        if status != 200:
            return self.send_json(502, {"error": "MediaMTX API unavailable", "streams": []})
        try:
            items = json.loads(body).get("items", [])
        except ValueError:
            items = []
        self.send_json(200, {"streams": summarize_paths(items)})

    def send_json(self, status, obj):
        self.send_bytes(status, json.dumps(obj).encode(), "application/json")

    def send_bytes(self, status, body, content_type, extra_headers=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        for k, v in (extra_headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def serve_viewer(self):
        body = VIEWER_HTML.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def serve_stream(self):
        self.send_response(200)
        self.send_header("Content-Type", "video/mp2t")
        self.send_header("Cache-Control", "no-cache, no-store")
        self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()

        q = []
        with clients_lock:
            clients.append(q)
        print(f"[http] +client ({len(clients)} total)")

        synced = False
        try:
            while True:
                if q:
                    chunk = q.pop(0)
                    # Sync to TS packet boundary on first chunk
                    if not synced:
                        idx = chunk.find(b'\x47')
                        if idx >= 0:
                            chunk = chunk[idx:]
                            synced = True
                        else:
                            continue
                    self.wfile.write(chunk)
                    self.wfile.flush()
                else:
                    time.sleep(0.002)
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        finally:
            with clients_lock:
                if q in clients:
                    clients.remove(q)
            print(f"[http] -client ({len(clients)} total)")

    def serve_stats(self):
        import json
        body = json.dumps({
            "clients": len(clients),
            "total_bytes": total_bytes,
            "ffmpeg_alive": ffmpeg_proc is not None and ffmpeg_proc.poll() is None,
        }).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def start_ffmpeg(quality):
    cmd = [
        "ffmpeg", "-y", "-hide_banner", "-loglevel", "warning",
        *capture_encode_args(quality, DRM_CARD, RENDER_NODE),
        "-f", "mpegts",
        "-muxdelay", "0", "-muxpreload", "0",
        "-flush_packets", "1",
        "pipe:1",
    ]
    print(f"[ffmpeg] {' '.join(cmd)}")
    os.makedirs(os.path.dirname(FFMPEG_LOG), exist_ok=True)
    with open(FFMPEG_LOG, "a") as log:  # Popen keeps its own copy of the fd
        return subprocess.Popen(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=log,
            env={**os.environ, "XDG_RUNTIME_DIR": "/run/user/1000"},
        )


def broadcast_loop():
    global ffmpeg_proc, total_bytes
    restart_count = 0

    while True:
        started = time.monotonic()
        ffmpeg_proc = start_ffmpeg(QUALITY)
        print(f"[ffmpeg] Started PID={ffmpeg_proc.pid}")

        while True:
            chunk = ffmpeg_proc.stdout.read(188 * 32)  # 6016 bytes = 32 TS packets
            if not chunk:
                break
            total_bytes += len(chunk)
            with clients_lock:
                for q in clients:
                    q.append(chunk)
                    # Keep queue tight - drop old data aggressively
                    while len(q) > 100:
                        q.pop(0)

        rc = ffmpeg_proc.wait()
        restart_count += 1
        print(f"[ffmpeg] Exited ({rc}), restart #{restart_count}")
        # A quick restart recovers from Gamescope changing the framebuffer
        # format. If FFmpeg cannot start at all (wrong device, no VAAPI H.264),
        # back off instead of spinning and filling the log in /tmp (RAM).
        time.sleep(0.5 if time.monotonic() - started > 5 else 5)


def get_ip():
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("8.8.8.8", 80))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except:
        return "localhost"


def main():
    global PORT, QUALITY, DRM_CARD, RENDER_NODE, MODE
    for i, a in enumerate(sys.argv[1:], 1):
        if i >= len(sys.argv) - 1:
            break
        if a == "--port":
            PORT = int(sys.argv[i + 1])
        elif a == "--quality":
            QUALITY = sys.argv[i + 1]
        elif a == "--card":
            DRM_CARD = sys.argv[i + 1]
        elif a == "--render":
            RENDER_NODE = sys.argv[i + 1]
        elif a == "--mode":
            MODE = sys.argv[i + 1]

    ip = get_ip()
    if MODE == "webrtc":
        # main.py runs MediaMTX and FFmpeg; this process only serves the viewer.
        print(f"[prysm] ▲ WebRTC viewer on :{PORT}, MediaMTX at {MEDIAMTX_WEBRTC}")
        print(f"[prysm] Viewer: http://{ip}:{PORT}/")
    else:
        print(f"[prysm] ▲ Starting on :{PORT} quality={QUALITY} card={DRM_CARD} render={RENDER_NODE}")
        print(f"[prysm] Viewer: http://{ip}:{PORT}/")
        print(f"[prysm] Stream: http://{ip}:{PORT}/stream")
        threading.Thread(target=broadcast_loop, daemon=True).start()

    # HTTP server (blocks)
    server = ThreadedHTTPServer(("0.0.0.0", PORT), Handler)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        if ffmpeg_proc:
            ffmpeg_proc.terminate()
        server.shutdown()


if __name__ == "__main__":
    main()
