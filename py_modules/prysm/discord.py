"""Discord "Go Live" helper: launch Discord or Vesktop, talk to its local IPC
socket, and toggle Go Live with its keyboard shortcut.

The QAM panel for this is src/components/DiscordPanel.tsx.
"""

from __future__ import annotations

import json
import logging
import os
import signal
import socket
import struct
import subprocess
import time

from .config import user_runtime_dir

FLATPAKS = {"vesktop": "dev.vencord.Vesktop", "discord": "com.discordapp.Discord"}
IPC_TIMEOUT_S = 2  # a silent Discord must not hang the plugin
GO_LIVE_SHORTCUT = "ctrl+shift+g"  # Discord's default Go Live toggle
X_DISPLAY = ":0"


class DiscordIPC:
    """Minimal client for Discord's local IPC socket (discord-ipc-N)."""

    OP_HANDSHAKE = 0
    OP_FRAME = 1

    def __init__(self, logger: logging.Logger, runtime_dir: str | None = None) -> None:
        self._log = logger
        self._runtime = runtime_dir or user_runtime_dir()
        self._sock: socket.socket | None = None

    @property
    def connected(self) -> bool:
        return self._sock is not None

    def find_socket(self) -> str | None:
        candidates = [os.path.join(self._runtime, f"app/{app}/discord-ipc-0") for app in FLATPAKS.values()]
        candidates += [os.path.join(self._runtime, f"discord-ipc-{i}") for i in range(10)]
        return next((path for path in candidates if os.path.exists(path)), None)

    def connect(self, client_id: str = "1") -> bool:
        self.disconnect()
        path = self.find_socket()
        if not path:
            self._log.warning("No Discord IPC socket found")
            return False
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(IPC_TIMEOUT_S)
        try:
            sock.connect(path)
            self._sock = sock
            self._send(self.OP_HANDSHAKE, {"v": 1, "client_id": client_id})
            _op, data = self._recv()
            if data and data.get("cmd") == "DISPATCH":
                self._log.info(f"Discord IPC connected via {path}")
                return True
            self._log.warning(f"Discord IPC handshake refused: {data}")
        except OSError as e:
            self._log.error(f"Discord IPC connect failed: {e}")
        self._sock = sock
        self.disconnect()  # never keep a half-open socket
        return False

    def get_voice_state(self) -> dict | None:
        if not self._sock:
            return None
        try:
            self._send(self.OP_FRAME, {"cmd": "GET_SELECTED_VOICE_CHANNEL", "nonce": "prysm-voice-state", "args": {}})
            return self._recv()[1]
        except OSError as e:
            self._log.error(f"Failed to get voice state: {e}")
            self.disconnect()
            return None

    def disconnect(self) -> None:
        if self._sock:
            try:
                self._sock.close()
            except OSError:
                pass
        self._sock = None

    def _send(self, op: int, payload: dict) -> None:
        encoded = json.dumps(payload).encode("utf-8")
        self._sock.sendall(struct.pack("<II", op, len(encoded)) + encoded)

    def _recv(self) -> tuple[int, dict | None]:
        header = self._sock.recv(8)
        if len(header) < 8:
            return -1, None
        op, length = struct.unpack("<II", header)
        data = b""
        while len(data) < length:
            chunk = self._sock.recv(length - len(data))
            if not chunk:
                break
            data += chunk
        try:
            payload = json.loads(data.decode("utf-8"))
        except ValueError:
            return op, None
        return op, payload if isinstance(payload, dict) else None


class DiscordApp:
    """Launches and detects the Discord or Vesktop Flatpak."""

    def __init__(self, logger: logging.Logger) -> None:
        self._log = logger
        self._process: subprocess.Popen | None = None

    @staticmethod
    def is_running() -> bool:
        try:
            return subprocess.run(["pgrep", "-f", "vesktop|Discord|discord"], capture_output=True).returncode == 0
        except OSError:
            return False

    def launch(self, client: str) -> bool:
        if self.is_running():
            return True
        flatpak_id = FLATPAKS.get(client, FLATPAKS["vesktop"])
        try:
            if subprocess.run(["flatpak", "info", flatpak_id], capture_output=True).returncode != 0:
                self._log.error(f"{flatpak_id} not installed")
                return False
            self._process = subprocess.Popen(
                ["flatpak", "run", flatpak_id],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,  # a full pipe would block it
                preexec_fn=os.setsid,
                env={**os.environ, "XDG_RUNTIME_DIR": user_runtime_dir(), "DISPLAY": X_DISPLAY},
            )
            self._log.info(f"Launched {flatpak_id}")
            return True
        except OSError as e:
            self._log.error(f"Failed to launch {flatpak_id}: {e}")
            return False

    def kill(self) -> None:
        if self._process:
            try:
                os.killpg(os.getpgid(self._process.pid), signal.SIGTERM)
            except (ProcessLookupError, OSError):
                pass
            self._process = None


def toggle_go_live() -> str:
    """Focus the Discord window and press the Go Live shortcut. Returns "" or an error.

    Blocking (about 0.5 s): call it through asyncio.to_thread.
    """
    env = {**os.environ, "DISPLAY": X_DISPLAY}
    steps = (
        ["xdotool", "search", "--name", "Discord", "windowactivate", "--sync"],
        ["xdotool", "key", GO_LIVE_SHORTCUT],
    )
    for i, cmd in enumerate(steps):
        if i:
            time.sleep(0.5)  # let the window take focus before the key press
        try:
            result = subprocess.run(cmd, capture_output=True, text=True, timeout=5, env=env)
        except (OSError, subprocess.TimeoutExpired) as e:
            return f"{cmd[0]} failed: {e}"
        if result.returncode != 0:
            return f"`{' '.join(cmd[:2])}` failed: {result.stderr.strip() or result.returncode}"
    return ""
