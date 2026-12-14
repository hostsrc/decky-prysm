"""Prysm's backend logic, imported by main.py (the Decky entry point).

Decky Loader puts the plugin's py_modules/ folder on sys.path, so main.py can
`import prysm`. server/stream_server.py, which runs as its own process, adds
the same folder to sys.path itself.

    config    ports, stream names, quality presets, paths
    devices   which GPU / DRM card to capture from
    capture   the FFmpeg arguments for kmsgrab → VAAPI H.264
    settings  the user's saved choices, validated
    engine    starting, watching and stopping a stream (MPEG-TS or WebRTC)
    discord   Discord / Vesktop "Go Live" helper
"""
