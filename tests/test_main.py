"""main.py: the callables the QAM uses, with a fake engine."""

import asyncio
import time

import pytest

import main
from prysm.engine import StartError


class FakeEngine:
    def __init__(self):
        self.running = False
        self.fail = None
        self.recover_ok = True
        self.last_error = ""
        self.calls = []

    def start(self, quality, method, webrtc_engine="mediamtx", per_player=False):
        self.calls.append(("start", quality, method, webrtc_engine, per_player))
        time.sleep(0.2)  # blocking, like real process start-up
        if self.fail:
            raise self.fail
        self.running = True

    def stop(self):
        self.calls.append(("stop",))
        self.running = False

    def check_and_recover(self):
        if not self.recover_ok:
            self.running = False
            self.last_error = "Streaming stopped: FFmpeg exited (1)"
        return self.recover_ok

    def viewer_url(self):
        return "http://10.0.0.2:7770/" if self.running else ""

    def viewer_addresses(self):
        return [{"label": "Local network", "url": self.viewer_url(), "name_url": ""}] if self.running else []

    def stats(self):
        return {"clients": 0}


def make_plugin():
    plugin = main.Plugin()
    plugin._setup()
    plugin.engine = FakeEngine()
    return plugin


def run(coro):
    return asyncio.run(coro)


def test_start_uses_saved_settings_and_reports_the_url(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.set_setting("stream_method", "webrtc")
        return plugin, await plugin.viewer_start()
    plugin, result = run(scenario())
    assert result == {"success": True, "url": "http://10.0.0.2:7770/"}
    assert plugin.engine.calls == [("start", "720p30", "webrtc", "mediamtx", False)]
    assert plugin.mode == "viewer" and ("mode_changed", "viewer") in decky.emitted


def test_start_error_is_returned_for_the_toast(decky):
    async def scenario():
        plugin = make_plugin()
        plugin.engine.fail = StartError("ffmpeg not found on this system")
        return plugin, await plugin.viewer_start()
    plugin, result = run(scenario())
    assert result == {"success": False, "error": "ffmpeg not found on this system"}
    assert plugin.mode == "idle"


def test_starting_does_not_freeze_the_event_loop(decky):
    async def scenario():
        plugin = make_plugin()
        ticks = 0

        async def ticker():
            nonlocal ticks
            while True:
                await asyncio.sleep(0.02)
                ticks += 1

        task = asyncio.create_task(ticker())
        await plugin.viewer_start()  # engine.start blocks for 0.2 s in a thread
        task.cancel()
        return ticks
    assert run(scenario()) >= 5


def test_failed_recovery_returns_to_idle_and_tells_the_qam(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.viewer_start()
        plugin.engine.recover_ok = False
        await plugin._watch_stream()
        return plugin
    plugin = run(scenario())
    assert plugin.mode == "idle"
    assert decky.emitted[-2:] == [("mode_changed", "idle"),
                                  ("stream_error", "Streaming stopped: FFmpeg exited (1)")]


def test_monitor_survives_a_bug_in_one_check(decky, monkeypatch):
    async def scenario():
        plugin = make_plugin()
        calls = 0

        async def flaky_watch():
            nonlocal calls
            calls += 1
            if calls == 1:
                raise RuntimeError("bug")
            plugin._monitoring = False
        monkeypatch.setattr(main, "MONITOR_INTERVAL_S", 0)
        monkeypatch.setattr(plugin, "_setup", lambda: None)
        monkeypatch.setattr(plugin, "_watch_stream", flaky_watch)
        plugin._monitoring = True
        await plugin._main()
        return calls
    assert run(scenario()) == 2


def test_stop_returns_to_idle(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.viewer_start()
        await plugin.viewer_stop()
        return plugin
    plugin = run(scenario())
    assert plugin.mode == "idle" and plugin.engine.calls[-1] == ("stop",)


def test_status_has_the_fields_the_qam_reads(decky, monkeypatch):
    monkeypatch.setattr(main.DiscordApp, "is_running", staticmethod(lambda: False))
    status = run(make_plugin().get_status())
    assert set(status) == {"mode", "viewer_url", "viewer_urls", "discord_running", "discord_ipc"}


def test_invalid_setting_is_refused(decky):
    with pytest.raises(ValueError):
        run(make_plugin().set_setting("stream_method", "hls"))
