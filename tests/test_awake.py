"""py_modules/prysm/awake.py: the sleep block held while someone watches."""

import logging

from prysm import awake


class FakeProc:
    def __init__(self, cmd, **kwargs):
        self.cmd, self.kwargs = cmd, kwargs
        self.returncode = None
        self.terminated = False

    def poll(self):
        return self.returncode

    def terminate(self):
        self.terminated = True
        self.returncode = -15

    def wait(self, timeout=None):
        return self.returncode

    def kill(self):
        self.returncode = -9


def make_block(monkeypatch, have_inhibit=True):
    started = []

    def popen(cmd, **kwargs):
        started.append(FakeProc(cmd, **kwargs))
        return started[-1]

    monkeypatch.setattr(awake.shutil, "which", lambda tool: "/usr/bin/systemd-inhibit" if have_inhibit else None)
    return awake.SleepBlock(logging.getLogger("prysm-test"), popen=popen), started


def test_hold_takes_one_sleep_block_and_release_ends_it(monkeypatch):
    block, started = make_block(monkeypatch)
    assert block.hold() and block.hold()  # the second call reuses the first block
    assert len(started) == 1 and block.held
    cmd = started[0].cmd
    assert cmd[:5] == ["systemd-inhibit", "--what=sleep", "--who=Prysm",
                       "--why=Someone is watching the stream", "--mode=block"]
    block.release()
    assert started[0].terminated and not block.held
    block.release()  # releasing twice is harmless


def test_a_block_that_died_is_taken_again(monkeypatch):
    block, started = make_block(monkeypatch)
    block.hold()
    started[0].returncode = 1  # systemd-inhibit exited
    assert not block.held
    block.hold()
    assert len(started) == 2 and block.held


def test_without_systemd_inhibit_nothing_is_held(monkeypatch):
    block, started = make_block(monkeypatch, have_inhibit=False)
    assert block.hold() is False
    assert not started and not block.held
