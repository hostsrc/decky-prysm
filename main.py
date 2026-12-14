"""Prysm - stream a SteamOS screen (Steam Deck, Steam Machine) to any browser.

Decky Loader entry point. Every `async def` without a leading underscore is
callable from the QAM panel (typed in src/lib/backend.ts). The work happens in
py_modules/prysm/: this file only wires it to Decky.

Blocking work (starting processes, subprocess calls, sockets) runs through
asyncio.to_thread so the QAM never freezes, and `_lock` makes start, stop and
automatic recovery wait for each other.
"""

import asyncio

import decky
from prysm.awake import SleepBlock
from prysm.discord import DiscordApp, DiscordIPC, toggle_go_live
from prysm.engine import StartError, StreamEngine
from prysm.settings import Settings

MONITOR_INTERVAL_S = 3

# What the QAM shows as active (PrysmStatus.mode in src/lib/backend.ts).
IDLE, VIEWER, DISCORD = "idle", "viewer", "discord"


class Plugin:
    # -- Lifecycle ----------------------------------------------------------

    def _setup(self) -> None:
        self.settings = Settings(decky.DECKY_PLUGIN_SETTINGS_DIR, decky.logger)
        self.engine = StreamEngine(decky.DECKY_PLUGIN_DIR, decky.logger)
        self.discord_ipc = DiscordIPC(decky.logger)
        self.discord_app = DiscordApp(decky.logger)
        self.awake = SleepBlock(decky.logger)
        self.mode = IDLE
        self._lock = asyncio.Lock()
        self._monitoring = True

    async def _main(self) -> None:
        self._setup()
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
                await asyncio.to_thread(self.awake.release)
                await self._set_mode(IDLE)
                await decky.emit("stream_error", self.engine.last_error or "Streaming stopped")
                return
            await self._update_awake()

    async def _update_awake(self) -> None:
        """Block sleep while the stream has viewers and the setting is on (prysm/awake.py)."""
        viewers = (await asyncio.to_thread(self.engine.stats)).get("clients", 0)
        if self.settings.get("keep_awake") and viewers > 0:
            await asyncio.to_thread(self.awake.hold)
        else:
            await asyncio.to_thread(self.awake.release)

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
            "awake": self.awake.held,  # sleep is blocked because someone is watching
        }

    # -- Streaming to browsers ----------------------------------------------

    async def viewer_start(self) -> dict:
        """Start streaming with the saved method and quality."""
        async with self._lock:
            try:
                await asyncio.to_thread(
                    self.engine.start, self.settings.get("viewer_quality"),
                    self.settings.get("stream_method"), self.settings.get("webrtc_engine"),
                    self.settings.get("per_player_streams"))
            except StartError as e:
                decky.logger.error(str(e))
                return {"success": False, "error": str(e)}
            await self._set_mode(VIEWER)
        url = self.engine.viewer_url()
        decky.logger.info(f"Prysm live at {url}")
        return {"success": True, "url": url}

    async def viewer_stop(self) -> dict:
        async with self._lock:
            await asyncio.to_thread(self.engine.stop)
            await asyncio.to_thread(self.awake.release)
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
