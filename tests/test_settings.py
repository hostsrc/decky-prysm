import json

import pytest

from prysm.settings import Settings


def test_defaults_when_no_file(tmp_path, logger):
    assert Settings(str(tmp_path), logger).all() == {
        "stream_method": "mpegts", "webrtc_engine": "rust", "per_player_streams": False,
        "viewer_quality": "720p60", "keep_awake": True, "audio": True, "preferred_client": "vesktop"}


def test_webrtc_engine_choice(tmp_path, logger):
    settings = Settings(str(tmp_path), logger)
    settings.set("webrtc_engine", "rust")
    assert Settings(str(tmp_path), logger).get("webrtc_engine") == "rust"
    with pytest.raises(ValueError):
        settings.set("webrtc_engine", "gstreamer")


def test_per_player_is_a_strict_boolean(tmp_path, logger):
    settings = Settings(str(tmp_path), logger)
    settings.set("per_player_streams", True)
    assert Settings(str(tmp_path), logger).get("per_player_streams") is True
    for bad in (1, "true", None):
        with pytest.raises(ValueError):
            settings.set("per_player_streams", bad)
    (tmp_path / "prysm.json").write_text('{"per_player_streams": 1}')
    assert Settings(str(tmp_path), logger).get("per_player_streams") is False


def test_old_file_keeps_valid_values_and_drops_the_rest(tmp_path, logger):
    (tmp_path / "prysm.json").write_text(json.dumps({
        "stream_method": "webrtc", "viewer_quality": "999p", "viewer_password": "x", "audio_enabled": True}))
    assert Settings(str(tmp_path), logger).all() == {
        "stream_method": "webrtc", "webrtc_engine": "rust", "per_player_streams": False,
        "viewer_quality": "720p60", "keep_awake": True, "audio": True, "preferred_client": "vesktop"}


@pytest.mark.parametrize("content", ["{not json", "[1, 2]", ""])
def test_unreadable_file_gives_defaults(tmp_path, logger, content):
    (tmp_path / "prysm.json").write_text(content)
    assert Settings(str(tmp_path), logger).get("stream_method") == "mpegts"


def test_set_saves_and_validates(tmp_path, logger):
    settings = Settings(str(tmp_path), logger)
    settings.set("viewer_quality", "1440p60")
    assert json.loads((tmp_path / "prysm.json").read_text())["viewer_quality"] == "1440p60"
    assert Settings(str(tmp_path), logger).get("viewer_quality") == "1440p60"
    with pytest.raises(ValueError):
        settings.set("viewer_quality", "4k240")
    with pytest.raises(ValueError):
        settings.set("viewer_password", "secret")
    assert not (tmp_path / "prysm.json.tmp").exists()
