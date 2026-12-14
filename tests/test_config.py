"""Values that are written down in more than one file must agree."""

import re

from conftest import ROOT
from prysm import config
from prysm.capture import capture_encode_args, scale_filter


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


def test_scale_keeps_aspect_and_never_upscales():
    assert scale_filter(720) == r"hwmap=derive_device=vaapi,scale_vaapi=w=-2:h=min(ih\,720):format=nv12"
    assert scale_filter(None) == "hwmap=derive_device=vaapi,scale_vaapi=format=nv12"


def test_unknown_quality_falls_back_to_720p30():
    assert capture_encode_args("bogus", "c", "r") == capture_encode_args("720p30", "c", "r")
    args = capture_encode_args("native60", "/dev/dri/card1", "/dev/dri/renderD128")
    assert args[args.index("-device") + 1] == "/dev/dri/card1"
    assert args[args.index("-b:v") + 1] == "30000k"


def test_every_preset_passes_frames_through_unpadded():
    # Without it FFmpeg padded 90 fps kmsgrab to a constant rate on the RTP
    # output and fell to 0.002x real time on a Steam Deck.
    for quality in config.PRESETS:
        args = capture_encode_args(quality, "c", "r")
        assert args[args.index("-fps_mode") + 1] == "passthrough", quality
