"""Fixed values shared by the plugin backend and server/stream_server.py.

Keep STREAM_NAME in sync with the paths in bin/mediamtx.yml
(tests/test_config.py checks it).
"""

from __future__ import annotations

import os
import pwd
import socket

# Viewers open http://<device>:VIEWER_PORT/ for both methods.
VIEWER_PORT = 7770

# MediaMTX (WebRTC method only), all on localhost; see bin/mediamtx.yml.
MEDIAMTX_RTSP = "rtsp://127.0.0.1:8554"
MEDIAMTX_WEBRTC = "http://127.0.0.1:8889"
MEDIAMTX_API = "http://127.0.0.1:9997"
MEDIAMTX_TCP_PORTS = (8554, 8889, 9997)  # RTSP, WebRTC signalling, API

# Rust engine (WebRTC method with webrtc_engine = "rust"); see
# docs/specs/rust-engine-parity.md. FFmpeg sends RTP for "screen" to
# RUST_RTP_PORTS["screen"] on localhost; viewers' media uses one UDP port.
RUST_RTP_PORTS = {"screen": 5004}
RUST_WEBRTC_UDP_PORT = 18189
RUST_PLAYER_BASE_PORT = 5006  # player n's RTP port: base + 2*(n-1); per-player streams only
RUST_AUDIO_PORT = 5002  # the screen's sound, Opus RTP (RTCP on 5003)
# Sound (the "audio" setting): Opus for WebRTC, AAC for MPEG-TS, both 48 kHz stereo.
AUDIO_KBPS = 128
RTP_PACKET_SIZE = 1200  # keeps RTP + SRTP + UDP/IP under a 1500-byte MTU
WEBRTC_ENGINES = ("rust", "mediamtx")
# Rust is the default since 2026-12-14 (Deck-tested: 0 lost at 60 and 90 fps,
# fewest dropped frames). MediaMTX stays selectable as the fallback; see
# docs/STREAMING.md.
DEFAULT_WEBRTC_ENGINE = "rust"

# "screen" is the whole display; p1..p8 are per-player views (PartyDeck, #1).
STREAM_NAME = r"(screen|p[1-8])"

# Logs of every process Prysm starts. /tmp is RAM on SteamOS: keep them small.
LOG_DIR = "/tmp/prysm"

# Quality presets: name → (max output height or None for the screen's own
# size, frames per second, bitrate in kbit/s). The QAM dropdown in
# src/components/ViewerPanel.tsx lists the same names.
#
# 90 and 120 fps only add new frames on a screen that refreshes that fast
# (Steam Deck OLED: 90 Hz; a Steam Machine on a 120 Hz TV); on a 60 Hz
# screen they repeat frames. The Deck's encoder kept up with 120 fps at
# 1280x800 (2026-12-14).
#
# Bitrates are averages; capture.rate_control_args lets peaks reach 1.5x.
# Measured with VMAF on gameplay (CS2 firefight, ETS2 city drive) on the
# Deck's encoder, 720p60: 8 Mbit/s → worst 5% of CS2 frames 86, 12 → 91,
# 16 → 93 (93+ looks clean). Easy scenes use less than the average.
PRESETS = {
    "480p30":   (480, 30, 3000),
    "720p30":   (720, 30, 7000),
    "720p60":   (720, 60, 12000),
    "720p90":   (720, 90, 16000),
    "720p120":  (720, 120, 20000),
    "1080p30":  (1080, 30, 12000),
    "1080p60":  (1080, 60, 20000),
    "1080p90":  (1080, 90, 28000),
    "1080p120": (1080, 120, 35000),
    "1440p60":  (1440, 60, 32000),
    "native60": (None, 60, 40000),
}
DEFAULT_QUALITY = "720p60"

STREAM_METHODS = ("mpegts", "webrtc")


def log_path(name: str) -> str:
    return os.path.join(LOG_DIR, name)


def user_runtime_dir(user: str | None = None) -> str:
    """XDG_RUNTIME_DIR of the desktop user (Decky's backend runs as root).

    Uses DECKY_USER when Decky sets it; falls back to uid 1000, the default
    user on SteamOS and Bazzite.
    """
    user = user or os.environ.get("DECKY_USER", "")
    try:
        uid = pwd.getpwnam(user).pw_uid if user else 1000
    except KeyError:
        uid = 1000
    return f"/run/user/{uid}"


def local_ip() -> str:
    """The LAN address other devices use to reach this one.

    Connecting a UDP socket sends nothing; it only asks the kernel which
    interface would be used for that route.
    """
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.connect(("8.8.8.8", 80))
            return s.getsockname()[0]
    except OSError:
        return "localhost"
