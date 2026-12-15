"""Values that are written down in more than one file must agree."""

import re

import pytest
from conftest import ROOT
from prysm import config
from prysm.capture import capture_encode_args, h264_level, scale_filter


def test_mediamtx_accepts_exactly_the_stream_names():
    yml = (ROOT / "bin" / "mediamtx.yml").read_text()
    names = {"screen"} | {f"p{i}" for i in range(1, 9)}
    assert re.search(r"^  screen:$", yml, re.M)
    player_pattern = re.search(r'^  "~(\^p\[1-8\]\$)":$', yml, re.M).group(1)
    for name in names:
        assert re.fullmatch(config.STREAM_NAME, name)
    assert not re.fullmatch(config.STREAM_NAME, "p9")
    assert re.fullmatch(player_pattern, "p8") and not re.fullmatch(player_pattern, "p9")


def test_mediamtx_tcp_ports_match_its_config():
    yml = (ROOT / "bin" / "mediamtx.yml").read_text()
    bound = {int(p) for p in re.findall(r"^(?:rtspAddress|webrtcAddress|apiAddress): 127\.0\.0\.1:(\d+)$", yml, re.M)}
    assert bound == set(config.MEDIAMTX_TCP_PORTS)


def test_qam_quality_dropdown_lists_every_preset():
    tsx = (ROOT / "src" / "components" / "ViewerPanel.tsx").read_text()
    block = tsx[tsx.index("QUALITY_OPTIONS"):tsx.index("];", tsx.index("QUALITY_OPTIONS"))]
    assert re.findall(r'data: "([^"]+)"', block) == list(config.PRESETS)


def test_qam_engine_dropdown_lists_every_engine_default_first():
    tsx = (ROOT / "src" / "components" / "ViewerPanel.tsx").read_text()
    block = tsx[tsx.index("ENGINE_OPTIONS = ["):tsx.index("];", tsx.index("ENGINE_OPTIONS = ["))]
    assert re.findall(r'data: "([^"]+)"', block) == list(config.WEBRTC_ENGINES)
    assert config.WEBRTC_ENGINES[0] == config.DEFAULT_WEBRTC_ENGINE == "rust"


def test_help_links_agree_between_the_qam_and_the_viewer_pages():
    links = (ROOT / "src" / "lib" / "links.ts").read_text()
    github = re.search(r'GITHUB_URL = "([^"]+)"', links).group(1)
    discord = re.search(r'DISCORD_URL = "([^"]+)"', links).group(1)
    assert (github, discord) == ("https://github.com/hostsrc/decky-prysm", "https://hostsrc.com/discord")
    for page in ("viewer.html", "mpegts_viewer.html"):
        html = (ROOT / "server" / page).read_text()
        assert f'href="{github}"' in html and f'href="{discord}"' in html, page


def test_scale_keeps_aspect_and_never_upscales():
    assert scale_filter(720) == r"hwmap=derive_device=vaapi,scale_vaapi=w=-2:h=min(ih\,720):format=nv12"
    assert scale_filter(None) == "hwmap=derive_device=vaapi,scale_vaapi=format=nv12"


def test_unknown_quality_falls_back_to_the_default():
    assert config.DEFAULT_QUALITY == "720p60"
    assert capture_encode_args("bogus", "c", "r") == capture_encode_args("720p60", "c", "r")
    args = capture_encode_args("native60", "/dev/dri/card1", "/dev/dri/renderD128")
    assert args[args.index("-device") + 1] == "/dev/dri/card1"
    assert args[args.index("-b:v") + 1] == "40000k"


def test_rate_control_is_variable_with_headroom_and_2s_keyframes():
    # VMAF on CS2 gameplay at 8 Mbit/s: worst 5% of frames 72 with constant
    # bitrate and a 0.5 s buffer, 86 with this.
    args = capture_encode_args("720p60", "c", "r")
    opt = lambda k: args[args.index(k) + 1]
    assert (opt("-rc_mode"), opt("-b:v"), opt("-maxrate"), opt("-bufsize")) == ("VBR", "12000k", "18000k", "12000k")
    assert (opt("-g"), opt("-bf"), opt("-quality"), opt("-profile:v")) == ("120", "0", "2", "high")


def test_sound_input_comes_right_after_the_screen_input():
    # FFmpeg applies options before an -i to that input: the sound input must
    # follow the screen's -i, before any encoder (output) option.
    args = capture_encode_args("720p60", "c", "r", audio=True)
    screen = args.index("kmsgrab")
    pulse = args.index("pulse")
    assert args[pulse - 1] == "-f" and args[pulse + 3:pulse + 5] == ["-i", "@DEFAULT_MONITOR@"]
    # synced to input 0, or the live audio throttles the video to ~11 fps
    assert args[args.index("-isync") + 1] == "0" and args.index("-isync") < pulse
    assert screen < pulse < args.index("-vaapi_device") < args.index("-c:v")
    assert "pulse" not in capture_encode_args("720p60", "c", "r")


def test_sound_codecs():
    from prysm.capture import audio_output_args
    opus = audio_output_args("libopus")
    assert opus[:4] == ["-c:a", "libopus", "-application", "lowdelay"]
    assert opus[opus.index("-b:a") + 1] == f"{config.AUDIO_KBPS}k"
    assert audio_output_args("aac")[:2] == ["-c:a", "aac"]


def test_mpegts_gets_1s_keyframes_webrtc_2s():
    # 2 s keyframes made mpegts.js play a 60 fps stream at 30 fps in Chrome.
    opt = lambda args, k: args[args.index(k) + 1]
    assert opt(capture_encode_args("720p60", "c", "r"), "-g") == "120"
    assert opt(capture_encode_args("720p60", "c", "r", keyframe_s=1), "-g") == "60"


@pytest.mark.parametrize("height, fps, level", [
    (720, 60, "4.2"), (720, 120, "4.2"), (1080, 60, "4.2"), (1080, 90, "5.1"),
    (1080, 120, "5.1"), (1440, 60, "5.1"), (None, 60, "5.2"), (480, 30, "4.2"),
])
def test_h264_level_is_the_lowest_that_fits(height, fps, level):
    assert h264_level(height, fps) == level


def test_every_preset_gets_a_valid_level():
    for quality, (height, fps, _) in config.PRESETS.items():
        args = capture_encode_args(quality, "c", "r")
        assert args[args.index("-level") + 1] in {"4.2", "5.1", "5.2"}, quality


def test_every_preset_passes_frames_through_unpadded():
    # Without it FFmpeg padded 90 fps kmsgrab to a constant rate on the RTP
    # output and fell to 0.002x real time on a Steam Deck.
    for quality in config.PRESETS:
        args = capture_encode_args(quality, "c", "r")
        assert args[args.index("-fps_mode") + 1] == "passthrough", quality
