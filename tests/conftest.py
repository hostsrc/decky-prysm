"""Test setup: make `prysm`, `stream_server` and `main` importable without Decky.

Decky Loader provides a `decky` module and puts py_modules/ on sys.path at
runtime; here a small stand-in `decky` module records emitted events.
"""

import logging
import socket
import sys
import types
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "py_modules"))
sys.path.insert(0, str(ROOT / "server"))
sys.path.insert(0, str(ROOT))


def _install_fake_decky() -> types.ModuleType:
    decky = types.ModuleType("decky")
    decky.logger = logging.getLogger("decky-test")
    decky.DECKY_PLUGIN_DIR = str(ROOT)
    decky.DECKY_PLUGIN_SETTINGS_DIR = str(ROOT / ".pytest-settings")
    decky.emitted = []

    async def emit(event, *args):
        decky.emitted.append((event, *args))

    decky.emit = emit
    sys.modules["decky"] = decky
    return decky


FAKE_DECKY = _install_fake_decky()


@pytest.fixture
def decky(tmp_path):
    FAKE_DECKY.DECKY_PLUGIN_SETTINGS_DIR = str(tmp_path / "settings")
    FAKE_DECKY.emitted.clear()
    return FAKE_DECKY


@pytest.fixture
def logger():
    return logging.getLogger("prysm-test")


@pytest.fixture
def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]
