"""Prysm - stream a SteamOS screen (Steam Deck, Steam Machine) to any browser.

Decky Loader entry point. Every `async def` without a leading underscore is
callable from the QAM panel (typed in src/lib/backend.ts). The work happens in
py_modules/prysm/: this file only wires it to Decky.

Blocking work (starting processes, subprocess calls, sockets) runs through
asyncio.to_thread so the QAM never freezes, and `_lock` makes start, stop and
automatic recovery wait for each other.
"""

import asyncio
import subprocess

import decky
from prysm.discord import DiscordApp, DiscordIPC, toggle_go_live
from prysm.engine import StartError, StreamEngine
from prysm.settings import Settings

MONITOR_INTERVAL_S = 3

# What the QAM shows as active (PrysmStatus.mode in src/lib/backend.ts).
IDLE, VIEWER, DISCORD = "idle", "viewer", "discord"


# v0.3.0 held a logind sleep block in a systemd-inhibit child process that
# outlived plugin restarts, so Steam's next suspend left the screen black.
V030_SLEEP_BLOCK = "^systemd-inhibit --what=sleep --who=Prysm "


def end_v030_sleep_blocks() -> None:
    """End sleep blocks a v0.3.0 install left behind (no-op when there are none)."""
    try:
        subprocess.run(["pkill", "-f", V030_SLEEP_BLOCK], check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
    except (OSError, subprocess.SubprocessError):
        pass


class Plugin:
    # -- Lifecycle ----------------------------------------------------------

    def _setup(self) -> None:
        self.settings = Settings(decky.DECKY_PLUGIN_SETTINGS_DIR, decky.logger)
        self.engine = StreamEngine(decky.DECKY_PLUGIN_DIR, decky.logger)
        self.discord_ipc = DiscordIPC(decky.logger)
        self.discord_app = DiscordApp(decky.logger)
        self.awake = False  # the QAM frontend holds Steam's suspend blocker while True
        self.mode = IDLE
        self._lock = asyncio.Lock()
        self._monitoring = True

    async def _main(self) -> None:
        self._setup()
        await asyncio.to_thread(end_v030_sleep_blocks)
        decky.logger.info("Prysm ready")

        # Processes die (FFmpeg does whenever Gamescope changes the framebuffer
        # format); restart them, or tell the QAM that streaming stopped.
        while self._monitoring:
            await asyncio.sleep(MONITOR_INTERVAL_S)
            try:
                await self._watch_stream()
            except Exception:  # a bug here must not end monitoring for the session
                decky.logger.exception("Stream monitor failed")

    async def _unload(self) -> None:
        self._monitoring = False
        await self.viewer_stop()
        self.discord_ipc.disconnect()
        decky.logger.info("Prysm unloaded")

    async def _watch_stream(self) -> None:
        async with self._lock:
            if self.mode != VIEWER:
                return
            if not await asyncio.to_thread(self.engine.check_and_recover):
                await self._set_awake(False)
                await self._set_mode(IDLE)
                await decky.emit("stream_error", self.engine.last_error or "Streaming stopped")
                return
            await self._update_awake()

    async def _update_awake(self) -> None:
        """Keep the device awake while the stream has viewers and keep_awake is on."""
        viewers = (await asyncio.to_thread(self.engine.stats)).get("clients", 0)
        await self._set_awake(bool(self.settings.get("keep_awake")) and viewers > 0)

    async def _set_awake(self, on: bool) -> None:
        # Steam decides when to suspend (idle timer, power button), so the
        # frontend holds Steam's own suspend blocker (src/lib/keepAwake.ts).
        # A logind block was tried in v0.3.0: logind refused the suspend, but
        # Steam had already blanked the screen and stayed black.
        if on == self.awake:
            return
        self.awake = on
        decky.logger.info("Keeping the device awake while someone watches" if on else "The device may sleep again")
        await decky.emit("awake_changed", on)

    async def _set_mode(self, mode: str) -> None:
        self.mode = mode
        await decky.emit("mode_changed", mode)

    # -- Settings -----------------------------------------------------------

    async def get_settings(self) -> dict:
        return self.settings.all()

    async def set_setting(self, key: str, value: object) -> None:
        self.settings.set(key, value)  # ValueError for unknown keys or values

    # -- Status -------------------------------------------------------------

    async def get_status(self) -> dict:
        return {
            "mode": self.mode,
            "viewer_url": self.engine.viewer_url(),
            "viewer_urls": await asyncio.to_thread(self.engine.viewer_addresses),
            "discord_running": await asyncio.to_thread(DiscordApp.is_running),
            "discord_ipc": self.discord_ipc.connected,
            "awake": self.awake,  # Steam suspend is blocked because someone is watching
        }

    # -- Streaming to browsers ----------------------------------------------

    async def viewer_start(self) -> dict:
        """Start streaming with the saved method and quality."""
        async with self._lock:
            try:
                await asyncio.to_thread(self.engine.start, *self._stream_settings())
            except StartError as e:
                decky.logger.error(str(e))
                return {"success": False, "error": str(e)}
            await self._set_mode(VIEWER)
        url = self.engine.viewer_url()
        decky.logger.info(f"Prysm live at {url}")
        return {"success": True, "url": url}

    async def viewer_apply(self) -> dict:
        """Apply the saved settings to a live stream. The QAM calls this after
        Quality or Stream audio changes while streaming (engine.apply decides
        whether viewers can stay connected)."""
        async with self._lock:
            if self.mode != VIEWER:
                return {"success": True}
            try:
                await asyncio.to_thread(self.engine.apply, *self._stream_settings())
            except StartError as e:
                decky.logger.error(str(e))
                await self._set_awake(False)
                await self._set_mode(IDLE)
                return {"success": False, "error": str(e)}
        return {"success": True}

    def _stream_settings(self) -> tuple:
        """engine.start / engine.apply arguments from the saved settings."""
        get = self.settings.get
        return (get("viewer_quality"), get("stream_method"), get("webrtc_engine"),
                get("per_player_streams"), get("audio"))

    async def viewer_stop(self) -> dict:
        async with self._lock:
            await asyncio.to_thread(self.engine.stop)
            await self._set_awake(False)
            if self.mode == VIEWER:
                await self._set_mode(IDLE)
        return {"success": True}

    async def get_stream_stats(self) -> dict:
        return await asyncio.to_thread(self.engine.stats)

    # -- Discord Go Live ----------------------------------------------------

    async def discord_launch(self) -> dict:
        """Launch Vesktop or Discord (the "preferred_client" setting) and connect to its IPC."""
        client = self.settings.get("preferred_client")
        if not await asyncio.to_thread(self.discord_app.launch, client):
            return {"success": False, "error": "Failed to launch Discord client"}
        for _ in range(15):  # the IPC socket appears a few seconds after launch
            await asyncio.sleep(1)
            if await asyncio.to_thread(self.discord_ipc.connect):
                return {"success": True}
        return {"success": False, "error": "Discord IPC not available yet - try again in a few seconds"}

    async def discord_get_voice(self) -> dict:
        state = await asyncio.to_thread(self.discord_ipc.get_voice_state)
        return {"success": state is not None, "data": state}

    async def discord_go_live(self) -> dict:
        """Press Discord's Go Live shortcut (its IPC has no "start stream" command)."""
        if not await asyncio.to_thread(DiscordApp.is_running):
            return {"success": False, "error": "Discord is not running"}
        error = await asyncio.to_thread(toggle_go_live)
        if error:
            return {"success": False, "error": error}
        await self._set_mode(DISCORD)
        return {"success": True}

    async def discord_stop_live(self) -> dict:
        """The Go Live shortcut is a toggle: pressing it again stops the stream."""
        error = await asyncio.to_thread(toggle_go_live)
        if error:
            return {"success": False, "error": error}
        await self._set_mode(IDLE)
        return {"success": True}
