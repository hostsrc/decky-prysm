"""py_modules/prysm/engine.py: real child processes where cheap, fakes for FFmpeg/MediaMTX."""

import os
import sys
import time

import pytest

from conftest import ROOT
from prysm import config, engine
from prysm.engine import ManagedProcess, MpegtsPipeline, StartError, StreamEngine, WebRtcPipeline


@pytest.fixture(autouse=True)
def tmp_logs(tmp_path, monkeypatch):
    monkeypatch.setattr(config, "LOG_DIR", str(tmp_path / "logs"))
    os.makedirs(config.LOG_DIR)


def py(code):
    return [sys.executable, "-c", code]


def _exists(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


# ── ManagedProcess ──

def test_stop_kills_the_whole_process_group(tmp_path):
    pid_file = tmp_path / "child.pid"
    # The parent starts a grandchild, as stream_server.py starts FFmpeg.
    proc = ManagedProcess("parent", py(
        "import subprocess, sys, time\n"
        "c = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
        f"open({str(pid_file)!r}, 'w').write(str(c.pid))\n"
        "time.sleep(60)"), "parent.log", dict(os.environ))
    proc.start()
    assert engine.wait_until(lambda: pid_file.exists() and pid_file.read_text(), 5)
    child = int(pid_file.read_text())
    proc.stop()
    assert not proc.alive
    assert engine.wait_until(lambda: not _exists(child), 3)


def test_start_and_wait_reports_an_early_exit():
    proc = ManagedProcess("Broken", py("print('boom'); raise SystemExit(3)"), "broken.log", dict(os.environ))
    with pytest.raises(StartError, match=r"Broken exited \(3\), see .*broken.log"):
        proc.start_and_wait(lambda: False)
    assert "boom" in open(proc.log).read()


def test_start_and_wait_times_out(monkeypatch):
    monkeypatch.setattr(engine, "READY_TIMEOUT_S", 0.3)
    proc = ManagedProcess("Slow", py("import time; time.sleep(60)"), "slow.log", dict(os.environ))
    with pytest.raises(StartError, match="did not start within"):
        proc.start_and_wait(lambda: False)
    proc.stop()


# ── MPEG-TS pipeline with the real stream_server.py ──

def test_mpegts_pipeline_starts_real_server_and_stops_it(monkeypatch, free_port):
    monkeypatch.setattr(config, "VIEWER_PORT", free_port)
    pipeline = MpegtsPipeline(str(ROOT), "720p30", "/dev/null", "/dev/null", dict(os.environ))
    pipeline.start()  # ready = /stats answers; FFmpeg itself may fail here (no kmsgrab)
    try:
        stats = pipeline.stats()
        assert stats["clients"] == 0 and "capture_alive" in stats
        assert pipeline.dead() == []
    finally:
        pipeline.stop()
    assert pipeline.dead() == pipeline.processes


def test_refuses_to_start_when_the_port_is_taken(monkeypatch, free_port):
    # A leftover server from a crash would pass the "does it answer" check.
    import socket
    monkeypatch.setattr(config, "VIEWER_PORT", free_port)
    with socket.socket() as squatter:
        squatter.bind(("127.0.0.1", free_port))
        squatter.listen()
        pipeline = MpegtsPipeline(str(ROOT), "720p30", "c", "r", dict(os.environ))
        with pytest.raises(StartError, match=f"Port {free_port} is already in use"):
            pipeline.start()
        assert pipeline.processes == []


# ── WebRTC recovery ──

class FakeProcess:
    def __init__(self, name, alive=True):
        self.name, self.alive, self.exit_code, self.stopped = name, alive, None if alive else 1, False

    def stop(self):
        self.stopped = True
        self.alive = False


def webrtc_with(alive_mediamtx, alive_viewer, alive_ffmpeg):
    p = WebRtcPipeline("/plugin", "720p30", "c", "r", {})
    p.mediamtx, p.viewer, p.ffmpeg = (FakeProcess("MediaMTX", alive_mediamtx),
                                      FakeProcess("Viewer", alive_viewer), FakeProcess("FFmpeg", alive_ffmpeg))
    p.processes = [p.mediamtx, p.viewer, p.ffmpeg]
    return p


def test_webrtc_restarts_only_ffmpeg_when_only_ffmpeg_died(monkeypatch):
    p = webrtc_with(True, True, False)
    restarted = []
    monkeypatch.setattr(p, "_start_capture", lambda: restarted.append(True))
    assert p.recover() is True and restarted == [True]
    assert not p.mediamtx.stopped and not p.viewer.stopped


def test_webrtc_falls_back_to_full_restart_on_any_error(monkeypatch):
    p = webrtc_with(True, True, False)

    def boom():
        raise OSError("log file not writable")
    monkeypatch.setattr(p, "_start_capture", boom)
    assert p.recover() is False


def test_webrtc_asks_for_a_full_restart_otherwise(monkeypatch):
    p = webrtc_with(False, True, False)
    monkeypatch.setattr(p, "_start_capture", lambda: pytest.fail("should not restart FFmpeg alone"))
    assert p.recover() is False


# ── StreamEngine with fake pipelines ──

class FakePipeline:
    method = "mpegts"
    instances = []
    fail_start = None

    def __init__(self, plugin_dir, quality, card, render, env, per_player=False, audio=False):
        self.args = (quality,)
        self.audio = audio
        self.env = env
        self.can_change_quality = False
        self.quality_changes = []
        self.stopped = False
        self.dead_list = []
        self.recover_result = False
        FakePipeline.instances.append(self)

    def start(self):
        if FakePipeline.fail_start:
            raise FakePipeline.fail_start

    def stop(self):
        self.stopped = True

    def dead(self):
        return self.dead_list

    def change_quality(self, quality):
        if self.can_change_quality:
            self.quality_changes.append(quality)
            return True
        return False

    def recover(self):
        return self.recover_result

    def stats(self):
        return {"clients": 2, "total_bytes": 10, "capture_alive": True}


@pytest.fixture
def fake_engine(monkeypatch, logger):
    FakePipeline.instances, FakePipeline.fail_start = [], None
    monkeypatch.setattr(engine, "MpegtsPipeline", FakePipeline)
    monkeypatch.setattr(engine, "WebRtcPipeline", FakePipeline)
    monkeypatch.setattr(engine, "RustWebRtcPipeline", FakePipeline)
    monkeypatch.setattr(engine.shutil, "which", lambda name: "/usr/bin/" + name)
    monkeypatch.setattr(engine, "detect_drm_devices", lambda: ("/dev/dri/card0", "/dev/dri/renderD128"))
    return StreamEngine("/plugin", logger)


@pytest.mark.parametrize("error", [StartError("MediaMTX exited (1)"), RuntimeError("surprise")])
def test_failed_start_leaves_nothing_running(fake_engine, error):
    FakePipeline.fail_start = error
    with pytest.raises(StartError):
        fake_engine.start("720p30", "webrtc")
    assert FakePipeline.instances[-1].stopped
    assert not fake_engine.running and fake_engine.viewer_url() == ""


def test_missing_ffmpeg_is_reported(fake_engine, monkeypatch):
    monkeypatch.setattr(engine.shutil, "which", lambda name: None)
    with pytest.raises(StartError, match="ffmpeg not found"):
        fake_engine.start("720p30", "mpegts")


def test_recover_keeps_streaming_when_pipeline_repairs_itself(fake_engine):
    fake_engine.start("1080p60", "webrtc")
    pipeline = FakePipeline.instances[-1]
    pipeline.dead_list, pipeline.recover_result = [FakeProcess("FFmpeg", alive=False)], True
    assert fake_engine.check_and_recover() is True
    assert len(FakePipeline.instances) == 1


def test_recover_restarts_with_the_same_settings(fake_engine):
    fake_engine.start("1080p60", "webrtc")
    FakePipeline.instances[-1].dead_list = [FakeProcess("MediaMTX", alive=False)]
    assert fake_engine.check_and_recover() is True
    assert FakePipeline.instances[0].stopped
    assert FakePipeline.instances[-1].args == ("1080p60",)
    assert fake_engine.stats()["method"] == "webrtc"


def test_restart_keeps_the_sound(fake_engine, tmp_path, monkeypatch):
    (tmp_path / "pulse").mkdir()
    (tmp_path / "pulse" / "native").write_text("")
    monkeypatch.setattr(config, "user_runtime_dir", lambda user=None: str(tmp_path))
    fake_engine.start("720p60", "webrtc", "rust", False, True)
    assert FakePipeline.instances[-1].audio is True
    assert FakePipeline.instances[-1].env["PULSE_SERVER"] == f"unix:{tmp_path}/pulse/native"
    FakePipeline.instances[-1].dead_list = [FakeProcess("FFmpeg", alive=False)]
    assert fake_engine.check_and_recover() is True
    assert FakePipeline.instances[-1].audio is True


def test_no_sound_server_streams_video_only(fake_engine, tmp_path, monkeypatch):
    monkeypatch.setattr(config, "user_runtime_dir", lambda user=None: str(tmp_path))  # no pulse/native
    fake_engine.start("720p60", "webrtc", "rust", False, True)
    assert FakePipeline.instances[-1].audio is False


def test_quality_change_on_webrtc_keeps_the_pipeline(fake_engine):
    fake_engine.start("720p60", "webrtc", "rust", False, False)
    first = FakePipeline.instances[-1]
    first.can_change_quality = True
    fake_engine.apply("1080p60", "webrtc", "rust", False, False)
    assert FakePipeline.instances[-1] is first and first.quality_changes == ["1080p60"]
    assert not first.stopped and fake_engine.stats()["quality"] == "1080p60"


def test_other_changes_restart_the_pipeline(fake_engine):
    fake_engine.start("720p60", "mpegts")
    first = FakePipeline.instances[-1]
    fake_engine.apply("1080p60", "mpegts")  # MPEG-TS can't change quality in place
    assert first.stopped and FakePipeline.instances[-1] is not first
    assert FakePipeline.instances[-1].args == ("1080p60",)
    second = FakePipeline.instances[-1]
    second.can_change_quality = True
    fake_engine.apply("1080p60", "webrtc", "rust")  # method changed
    assert second.stopped and FakePipeline.instances[-1].args == ("1080p60",)


def test_apply_with_nothing_changed_does_nothing(fake_engine):
    fake_engine.start("720p60", "mpegts")
    first = FakePipeline.instances[-1]
    fake_engine.apply("720p60", "mpegts")
    assert FakePipeline.instances[-1] is first and not first.stopped


def test_failed_restart_stops_and_explains(fake_engine):
    fake_engine.start("720p30", "mpegts")
    FakePipeline.instances[-1].dead_list = [FakeProcess("Stream server", alive=False)]
    FakePipeline.fail_start = StartError("Stream server exited (1)")
    assert fake_engine.check_and_recover() is False
    assert not fake_engine.running
    assert fake_engine.last_error == "Streaming stopped: Stream server exited (1)"


def test_unexpected_error_during_restart_stops_cleanly(fake_engine, monkeypatch):
    fake_engine.start("720p30", "mpegts")
    FakePipeline.instances[-1].dead_list = [FakeProcess("Stream server", alive=False)]

    def broken_detect():
        raise PermissionError("/sys/class/drm")
    monkeypatch.setattr(engine, "detect_drm_devices", broken_detect)
    assert fake_engine.check_and_recover() is False
    assert not fake_engine.running and "PermissionError" not in fake_engine.last_error
    assert fake_engine.last_error == "Streaming stopped: /sys/class/drm"


def test_stats_when_idle(fake_engine):
    assert fake_engine.stats() == {"clients": 0, "total_bytes": 0, "capture_alive": False,
                                   "quality": "", "method": ""}
