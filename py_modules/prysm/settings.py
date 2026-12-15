"""The user's saved choices (prysm.json in Decky's settings folder).

Only the keys in SCHEMA exist. Values outside a key's choices fall back to
its default, so an old or hand-edited file can't break streaming.
"""

from __future__ import annotations

import json
import logging
from pathlib import Path

from .config import DEFAULT_QUALITY, DEFAULT_WEBRTC_ENGINE, PRESETS, STREAM_METHODS, WEBRTC_ENGINES

# key → (default, allowed values)
SCHEMA: dict[str, tuple[object, tuple[object, ...]]] = {
    "stream_method": ("mpegts", STREAM_METHODS),
    # MediaMTX is the fallback engine; a saved choice is kept. docs/STREAMING.md
    "webrtc_engine": (DEFAULT_WEBRTC_ENGINE, WEBRTC_ENGINES),
    # One stream per PartyDeck player (p1..p8); Rust engine only. docs/specs/native-pipewire-capture.md
    "per_player_streams": (False, (False, True)),
    "viewer_quality": (DEFAULT_QUALITY, tuple(PRESETS)),
    # Block sleep while someone watches (prysm/awake.py); the power button waits too.
    "keep_awake": (True, (True, False)),
    # The device's sound on the screen stream (games, and voice chat too).
    "audio": (True, (True, False)),
    "preferred_client": ("vesktop", ("vesktop", "discord")),  # Discord Go Live
}


class Settings:
    def __init__(self, settings_dir: str, logger: logging.Logger) -> None:
        self._path = Path(settings_dir) / "prysm.json"
        self._log = logger
        self._data = self._load()

    def get(self, key: str):
        return self._data[key]

    def set(self, key: str, value: object) -> None:
        if key not in SCHEMA:
            raise ValueError(f"unknown setting {key!r}")
        if not any(value is allowed or (type(value) is type(allowed) and value == allowed)
                   for allowed in SCHEMA[key][1]):  # strict: 1 is not True
            raise ValueError(f"{value!r} is not a valid {key}")
        self._data[key] = value
        self._save()

    def all(self) -> dict[str, object]:
        return dict(self._data)

    def _load(self) -> dict[str, object]:
        saved: dict = {}
        if self._path.exists():
            try:
                saved = json.loads(self._path.read_text())
            except (OSError, ValueError) as e:
                self._log.warning(f"Ignoring unreadable {self._path}: {e}")
        if not isinstance(saved, dict):
            saved = {}
        return {
            key: saved[key] if any(saved.get(key) is a or (type(saved.get(key)) is type(a) and saved.get(key) == a)
                                   for a in allowed) else default
            for key, (default, allowed) in SCHEMA.items()
        }

    def _save(self) -> None:
        self._path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self._path.with_suffix(".json.tmp")
        tmp.write_text(json.dumps(self._data, indent=2))
        tmp.replace(self._path)  # never leave a half-written file
