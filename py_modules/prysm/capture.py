"""FFmpeg arguments for capturing the screen (kmsgrab) and encoding it (VAAPI H.264).

Used by both methods: stream_server.py adds an MPEG-TS output, and the WebRTC
pipeline adds an RTSP output to MediaMTX.
"""

from __future__ import annotations

from .config import DEFAULT_QUALITY, PRESETS


def scale_filter(height: int | None) -> str:
    """kmsgrab frame → VAAPI NV12, keeping the screen's aspect ratio.

    The width follows the height (-2 = keep aspect, even number for H.264), so
    a 16:10 Steam Deck stays 16:10 and a 16:9 TV stays 16:9. min(ih, height)
    never upscales: 1080p on an 800p Deck stays 800p. None keeps the size.
    """
    size = "" if height is None else f"w=-2:h=min(ih\\,{height}):"
    return f"hwmap=derive_device=vaapi,scale_vaapi={size}format=nv12"


def capture_encode_args(quality: str, card: str, render: str) -> list[str]:
    """Input + filter + encoder arguments, without the output. Unknown quality → 720p30."""
    height, fps, kbps = PRESETS.get(quality, PRESETS[DEFAULT_QUALITY])
    return [
        "-fflags", "nobuffer",
        "-flags", "low_delay",
        "-device", card,
        "-framerate", str(fps),
        "-f", "kmsgrab", "-i", "-",
        "-vaapi_device", render,
        "-vf", scale_filter(height),
        "-c:v", "h264_vaapi",
        "-b:v", f"{kbps}k", "-maxrate", f"{kbps}k",
        "-bufsize", f"{kbps // 2}k",
        "-g", str(fps), "-bf", "0",
        # Send each captured frame once, with its capture time. With the RTP,
        # RTSP and MPEG-TS muxers FFmpeg otherwise pads to a constant rate; at
        # 90 fps on a Steam Deck that ran away (111854 duplicates in 8 s of
        # input, 0.002x real time). At 30/60 fps it changes nothing.
        "-fps_mode", "passthrough",
    ]
