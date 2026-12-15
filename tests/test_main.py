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
        self.clients = 0

    def start(self, quality, method, webrtc_engine="mediamtx", per_player=False, audio=False):
        self.calls.append(("start", quality, method, webrtc_engine, per_player, audio))
        time.sleep(0.2)  # blocking, like real process start-up
        if self.fail:
            raise self.fail
        self.running = True

    def stop(self):
        self.calls.append(("stop",))
        self.running = False

    def apply(self, quality, method, webrtc_engine="mediamtx", per_player=False, audio=False):
        self.calls.append(("apply", quality, method, webrtc_engine, per_player, audio))
        if self.fail:
            self.running = False
            raise self.fail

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
        return {"clients": self.clients}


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
    assert plugin.engine.calls == [("start", "720p60", "webrtc", "rust", False, True)]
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
    assert set(status) == {"mode", "viewer_url", "viewer_urls", "discord_running", "discord_ipc", "awake"}


def test_invalid_setting_is_refused(decky):
    with pytest.raises(ValueError):
        run(make_plugin().set_setting("stream_method", "hls"))


def test_sleep_is_blocked_only_while_someone_watches(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.viewer_start()
        await plugin._watch_stream()
        nobody = plugin.awake
        plugin.engine.clients = 2
        await plugin._watch_stream()
        watched = plugin.awake
        plugin.engine.clients = 0
        await plugin._watch_stream()
        left = plugin.awake
        return nobody, watched, left
    assert run(scenario()) == (False, True, False)


def test_keep_awake_off_never_blocks_sleep(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.set_setting("keep_awake", False)
        await plugin.viewer_start()
        plugin.engine.clients = 3
        await plugin._watch_stream()
        return plugin.awake
    assert run(scenario()) is False


def test_stopping_or_failing_releases_the_block(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.viewer_start()
        plugin.engine.clients = 1
        await plugin._watch_stream()
        held_live = plugin.awake
        await plugin.viewer_stop()
        after_stop = plugin.awake
        await plugin.viewer_start()
        await plugin._watch_stream()
        plugin.engine.recover_ok = False
        await plugin._watch_stream()
        return held_live, after_stop, plugin.awake, plugin.mode
    assert run(scenario()) == (True, False, False, "idle")


def test_awake_changes_are_sent_to_the_frontend_once(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.viewer_start()
        plugin.engine.clients = 1
        await plugin._watch_stream()
        await plugin._watch_stream()  # unchanged: no second event
        await plugin.viewer_stop()
    run(scenario())
    events = [e for e in decky.emitted if e[0] == "awake_changed"]
    assert events == [("awake_changed", True), ("awake_changed", False)]


def test_leftover_v030_sleep_blocks_are_ended(monkeypatch):
    calls = []
    monkeypatch.setattr(main.subprocess, "run", lambda cmd, **kw: calls.append(cmd))
    main.end_v030_sleep_blocks()
    assert calls == [["pkill", "-f", "^systemd-inhibit --what=sleep --who=Prysm "]]


def test_v030_cleanup_pattern_matches_only_its_own_command():
    import re
    v030 = "systemd-inhibit --what=sleep --who=Prysm --why=Someone is watching the stream --mode=block sleep infinity"
    assert re.search(main.V030_SLEEP_BLOCK, v030)
    assert not re.search(main.V030_SLEEP_BLOCK, "systemd-inhibit --what=sleep --who=Steam --mode=block sleep 1")


def test_apply_while_live_uses_the_saved_settings(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.viewer_start()
        await plugin.set_setting("viewer_quality", "1080p60")
        return plugin, await plugin.viewer_apply()
    plugin, result = run(scenario())
    assert result == {"success": True}
    assert plugin.engine.calls[-1] == ("apply", "1080p60", "mpegts", "rust", False, True)


def test_apply_when_idle_does_nothing(decky):
    plugin = make_plugin()
    assert run(plugin.viewer_apply()) == {"success": True}
    assert plugin.engine.calls == []


def test_failed_apply_returns_to_idle_with_the_error(decky):
    async def scenario():
        plugin = make_plugin()
        await plugin.viewer_start()
        plugin.engine.fail = StartError("FFmpeg exited (1)")
        return plugin, await plugin.viewer_apply()
    plugin, result = run(scenario())
    assert result == {"success": False, "error": "FFmpeg exited (1)"}
    assert plugin.mode == "idle"
