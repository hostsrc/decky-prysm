"""Which DRM card to capture from, and which render node encodes it."""

from __future__ import annotations

import glob
import os

DEFAULT_DRM_CARD = "/dev/dri/card0"
DEFAULT_RENDER_NODE = "/dev/dri/renderD128"


def _read_text(path: str) -> str:
    try:
        with open(path) as f:
            return f.read().strip()
    except OSError:
        return ""


def detect_drm_devices(sysfs: str = "/sys/class/drm", dev: str = "/dev/dri") -> tuple[str, str]:
    """Pick the DRM card that drives the display and its matching render node.

    card0 is not always the GPU: with simpledrm (Bazzite, newer SteamOS and
    other Fedora/Arch kernels) the AMD GPU is often card1. kmsgrab needs the
    card that scans out the screen, and VAAPI needs that same GPU's render node.

    Score per card: +2 if a connector is connected, +1 if the driver is amdgpu.
    Cards without a render node (display-only, e.g. simpledrm) are skipped.
    PRYSM_DRM_CARD / PRYSM_RENDER_NODE override the result.
    """
    best: tuple[int, str, str] | None = None
    for card_path in sorted(glob.glob(os.path.join(sysfs, "card[0-9]*"))):
        name = os.path.basename(card_path)
        if "-" in name:  # connector entry such as card1-eDP-1
            continue
        renders = sorted(glob.glob(os.path.join(card_path, "device", "drm", "renderD*")))
        if not renders:
            continue
        connected = any(
            _read_text(os.path.join(c, "status")) == "connected"
            for c in glob.glob(os.path.join(sysfs, f"{name}-*"))
        )
        driver = os.path.basename(os.path.realpath(os.path.join(card_path, "device", "driver")))
        score = (2 if connected else 0) + (1 if driver == "amdgpu" else 0)
        if best is None or score > best[0]:
            best = (score, os.path.join(dev, name), os.path.join(dev, os.path.basename(renders[0])))

    card, render = (best[1], best[2]) if best else (DEFAULT_DRM_CARD, DEFAULT_RENDER_NODE)
    return os.environ.get("PRYSM_DRM_CARD", card), os.environ.get("PRYSM_RENDER_NODE", render)
