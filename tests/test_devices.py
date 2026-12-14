import os

import pytest

from prysm.devices import detect_drm_devices


def make_card(sysfs, name, driver, render=None, connector=None, status="connected"):
    """Fake /sys/class/drm/<name> with its driver link, render node and one connector."""
    device = sysfs / name / "device"
    (device / "drm").mkdir(parents=True)
    if render:
        (device / "drm" / render).mkdir()
    driver_dir = sysfs.parent / "drivers" / driver
    driver_dir.mkdir(parents=True, exist_ok=True)
    os.symlink(driver_dir, device / "driver")
    if connector:
        (sysfs / f"{name}-{connector}").mkdir()
        (sysfs / f"{name}-{connector}" / "status").write_text(status + "\n")


@pytest.fixture(autouse=True)
def no_overrides(monkeypatch):
    monkeypatch.delenv("PRYSM_DRM_CARD", raising=False)
    monkeypatch.delenv("PRYSM_RENDER_NODE", raising=False)


def test_bazzite_skips_display_only_card0(tmp_path):
    sysfs = tmp_path / "sys"
    make_card(sysfs, "card0", "simpledrm", render=None, connector="Unknown-1")
    make_card(sysfs, "card1", "amdgpu", render="renderD128", connector="eDP-1")
    assert detect_drm_devices(str(sysfs)) == ("/dev/dri/card1", "/dev/dri/renderD128")


def test_steam_deck_single_gpu(tmp_path):
    sysfs = tmp_path / "sys"
    make_card(sysfs, "card0", "amdgpu", render="renderD128", connector="eDP-1")
    assert detect_drm_devices(str(sysfs)) == ("/dev/dri/card0", "/dev/dri/renderD128")


def test_prefers_the_card_driving_the_screen(tmp_path):
    sysfs = tmp_path / "sys"
    make_card(sysfs, "card0", "i915", render="renderD128", connector="eDP-1")
    make_card(sysfs, "card1", "amdgpu", render="renderD129", connector="DP-1", status="disconnected")
    assert detect_drm_devices(str(sysfs)) == ("/dev/dri/card0", "/dev/dri/renderD128")


def test_falls_back_to_card0_without_sysfs(tmp_path):
    assert detect_drm_devices(str(tmp_path / "missing")) == ("/dev/dri/card0", "/dev/dri/renderD128")


def test_environment_overrides(tmp_path, monkeypatch):
    sysfs = tmp_path / "sys"
    make_card(sysfs, "card1", "amdgpu", render="renderD128", connector="eDP-1")
    monkeypatch.setenv("PRYSM_DRM_CARD", "/dev/dri/card7")
    assert detect_drm_devices(str(sysfs)) == ("/dev/dri/card7", "/dev/dri/renderD128")
