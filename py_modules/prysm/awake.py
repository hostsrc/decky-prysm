"""Keep the device awake while someone is watching.

In Game Mode, Steam suspends the device after its idle timeout by asking
logind to suspend. Viewers then lose the picture, although the stream is
running. A logind "sleep" block inhibitor held by root makes logind refuse
that request (BlockedByInhibitorLock): Steam's user may suspend, but may not
override another user's block without an admin password (polkit
login1.suspend-ignore-inhibit is auth_admin_keep on SteamOS). Checked on a
Steam Deck on 2026-12-14.

The power button goes through the same request, so it can't suspend the
device either while the block is held; the QAM says so next to the toggle.
"""

from __future__ import annotations

import logging
import shutil
import subprocess

INHIBIT_CMD = [
    "systemd-inhibit", "--what=sleep", "--who=Prysm",
    "--why=Someone is watching the stream", "--mode=block",
    "sleep", "infinity",
]


class SleepBlock:
    """A logind sleep block held by a `systemd-inhibit` child process."""

    def __init__(self, logger: logging.Logger, popen=subprocess.Popen) -> None:
        self._log = logger
        self._popen = popen
        self._proc: subprocess.Popen | None = None

    @property
    def held(self) -> bool:
        return self._proc is not None and self._proc.poll() is None

    def hold(self) -> bool:
        """Take the block if it isn't held. False when systemd-inhibit is missing or fails."""
        if self.held:
            return True
        if shutil.which("systemd-inhibit") is None:
            return False
        try:
            self._proc = self._popen(INHIBIT_CMD, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                     stderr=subprocess.DEVNULL, start_new_session=True)
        except OSError as e:
            self._log.warning(f"Could not keep the device awake: {e}")
            self._proc = None
            return False
        self._log.info("Keeping the device awake while someone watches")
        return True

    def release(self) -> None:
        proc, self._proc = self._proc, None
        if proc is None or proc.poll() is not None:
            return
        proc.terminate()
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=2)
        self._log.info("The device may sleep again")
