"""FFmpeg arguments for capturing the screen (kmsgrab) and encoding it (VAAPI H.264).

Used by both methods: stream_server.py adds an MPEG-TS output, and the WebRTC
pipeline adds an RTSP output to MediaMTX.
"""

from __future__ import annotations

from .config import AUDIO_KBPS, DEFAULT_QUALITY, PRESETS


def scale_filter(height: int | None) -> str:
    """kmsgrab frame → VAAPI NV12, keeping the screen's aspect ratio.

    The width follows the height (-2 = keep aspect, even number for H.264), so
    a 16:10 Steam Deck stays 16:10 and a 16:9 TV stays 16:9. min(ih, height)
    never upscales: 1080p on an 800p Deck stays 800p. None keeps the size.
    """
    size = "" if height is None else f"w=-2:h=min(ih\\,{height}):"
    return f"hwmap=derive_device=vaapi,scale_vaapi={size}format=nv12"


# (level, max macroblocks per frame, max macroblocks per second) from the
# H.264 spec, table A-1. Lowest first.
H264_LEVELS = (("4.2", 8704, 522240), ("5.1", 36864, 983040), ("5.2", 36864, 2073600))


def h264_level(height: int | None, fps: int) -> str:
    """The lowest H.264 level that fits a 16:9 frame of `height` (None: up to 2160) at `fps`.

    With -fps_mode passthrough the encoder does not know the rate and labels
    every stream level 6.2, which some phone decoders refuse.
    """
    h = height or 2160
    w = -(-h * 16 // 9)
    mbs = -(-w // 16) * -(-h // 16)
    for level, max_frame, max_rate in H264_LEVELS:
        if mbs <= max_frame and mbs * fps <= max_rate:
            return level
    return H264_LEVELS[-1][0]


def rate_control_args(kbps: int, fps: int, keyframe_s: int = 2) -> list[str]:
    """h264_vaapi rate control tuned on gameplay (CS2 and ETS2 clips, VMAF, Steam Deck).

    Variable bitrate, peaks to 1.5x, 1 s buffer: at the same 8 Mbit/s the
    worst 5% of CS2 frames scored 86 instead of 72 with the old constant
    bitrate and 0.5 s buffer. Keyframes every 2 s: +6 on those frames.
    quality 2: a little better at the same speed; 4 and up halve the
    encoder's speed (105 fps at 1080p) for under 1 VMAF point.

    MPEG-TS asks for 1 s keyframes: with 2 s, mpegts.js in the browser played
    a 60 fps stream at 30 fps (Steam Deck, Chrome, 2026-12-14). WebRTC plays
    2 s keyframes at full rate.
    """
    return [
        "-rc_mode", "VBR",
        "-b:v", f"{kbps}k", "-maxrate", f"{kbps * 3 // 2}k", "-bufsize", f"{kbps}k",
        "-g", str(fps * keyframe_s), "-bf", "0",
        "-quality", "2",
    ]


# What the active output plays (speakers, headphones or HDMI), through
# PipeWire's PulseAudio server; PULSE_SERVER in the environment points at it.
AUDIO_SOURCE = "@DEFAULT_MONITOR@"


def audio_input_args() -> list[str]:
    """The device's sound as FFmpeg's second input, in 10 ms fragments (low delay).

    -isync 0 syncs its timestamps to the screen input. Without it, FFmpeg's
    scheduler paced the whole pipeline to the live audio and the video fell
    from 57 to 11 fps on a Steam Deck (FFmpeg 8.1, 2026-12-15).
    """
    return ["-thread_queue_size", "1024", "-isync", "0",
            "-f", "pulse", "-fragment_size", "1920", "-i", AUDIO_SOURCE]


def audio_output_args(codec: str) -> list[str]:
    """Encoder options for the sound: "libopus" (WebRTC) or "aac" (MPEG-TS)."""
    extra = ["-application", "lowdelay"] if codec == "libopus" else []
    return ["-c:a", codec, *extra, "-b:a", f"{AUDIO_KBPS}k", "-ar", "48000", "-ac", "2"]


def capture_encode_args(quality: str, card: str, render: str, keyframe_s: int = 2,
                        audio: bool = False) -> list[str]:
    """Inputs + filter + video encoder arguments, without the output. Unknown quality → the default.

    With `audio`, the sound is input 1 (screen is input 0); the caller maps it
    (`-map 1:a`) and adds `audio_output_args`. Every input must come before the
    output options, so the sound input goes right after the screen's.
    """
    height, fps, kbps = PRESETS.get(quality, PRESETS[DEFAULT_QUALITY])
    return [
        "-fflags", "nobuffer",
        "-flags", "low_delay",
        "-device", card,
        "-framerate", str(fps),
        "-f", "kmsgrab", "-i", "-",
        *(audio_input_args() if audio else []),
        "-vaapi_device", render,
        "-vf", scale_filter(height),
        "-c:v", "h264_vaapi",
        "-profile:v", "high", "-level", h264_level(height, fps),
        *rate_control_args(kbps, fps, keyframe_s),
        # Send each captured frame once, with its capture time. With the RTP,
        # RTSP and MPEG-TS muxers FFmpeg otherwise pads to a constant rate; at
        # 90 fps on a Steam Deck that ran away (111854 duplicates in 8 s of
        # input, 0.002x real time). At 30/60 fps it changes nothing.
        "-fps_mode", "passthrough",
    ]
