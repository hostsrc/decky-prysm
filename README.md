<p align="center">
  <img src="assets/prysm-banner.png" alt="Prysm" width="100%">
</p>

<p align="center">
  <strong>Stream your SteamOS screen (Steam Deck, Steam Machine) to any browser.</strong><br>
  Hardware accelerated, one-tap start from Game Mode.
</p>

<p align="center">
  <a href="https://github.com/hostsrc/decky-prysm/releases"><img src="https://img.shields.io/github/v/release/hostsrc/decky-prysm?style=flat-square" alt="Release"></a>
  <a href="https://github.com/hostsrc/decky-prysm/blob/main/LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square" alt="License: GPL-3.0"></a>
  <a href="https://github.com/hostsrc/decky-prysm/actions"><img src="https://img.shields.io/github/actions/workflow/status/hostsrc/decky-prysm/build.yml?style=flat-square&label=build" alt="Build"></a>
  <a href="https://hostsrc.com/discord"><img src="https://img.shields.io/badge/discord-join-5865F2?style=flat-square&logo=discord&logoColor=white" alt="Discord"></a>
</p>

<p align="center">
  Questions or ideas? Join us on <a href="https://hostsrc.com/discord">Discord</a>, or open an <a href="https://github.com/hostsrc/decky-prysm/issues">issue</a>.
  In Game Mode, the <strong>Help</strong> section under Prysm in the QAM opens the <a href="docs/STREAMING.md">streaming guide</a>, GitHub issues and Discord.
</p>

## Showcase

<p align="center">
  <img src="assets/preview_home.png" alt="Prysm home panel" width="32%">
  <img src="assets/preview_start.jpeg" alt="Prysm start streaming" width="32%">
  <img src="assets/preview_stop.jpeg" alt="Prysm stop streaming" width="32%">
</p>

## How It Works

```
Steam Deck / Steam Machine (Game Mode)
┌────────────────────────────────────────────────────────┐
│                                                        │
│  Gamescope → kmsgrab → FFmpeg (VAAPI H.264)            │
│                            │                           │
│                    ┌───────┴────────┐                  │
│                    │                │                  │
│              MPEG-TS HTTP      MediaMTX RTSP           │
│              (stream_server)   (WebRTC relay)          │
│                    │                │                  │
│                 :7770     :7770 viewer + WHEP relay    │
│                                                        │
│  Decky QAM: [Start Streaming] Quality Method           │
└────────────────────┬───────────────┬───────────────────┘
                     │               │
              ┌──────▼──────┐ ┌──────▼──────┐
              │ mpegts.js   │ │ WebRTC      │
              │ ~500ms      │ │ ~200ms      │
              │ Any browser │ │ multi-view  │
              └─────────────┘ └─────────────┘
```

## Features

- **One-tap streaming** from the QAM (Quick Access Menu)
- **Two streaming methods:**
  - **MPEG-TS** - stable, ~500ms latency, works everywhere
  - **WebRTC** - lower latency, served by the Rust engine (default) or MediaMTX (fallback), with a multi-stream viewer: pick a stream or show them all in a grid, switch live, bookmark one (`#p2`). With the Rust engine, each PartyDeck player can get their own stream ([#1](https://github.com/hostsrc/decky-prysm/issues/1)). [docs/STREAMING.md](docs/STREAMING.md) compares the options
- **VAAPI hardware encoding** - H.264 on AMD GPU, near-zero CPU usage
- **Quality presets** - 480p30, 720p30/60/90/120, 1080p30/60/90/120, 1440p60 and Native 60fps. The stream keeps the screen's aspect ratio (16:10 on the Deck, 16:9 on a TV) and is never upscaled, so 1080p on an 800p Deck streams at 800p. 90 and 120 fps only add frames on a screen that refreshes that fast: the Steam Deck OLED runs at up to 90 Hz, the LCD Deck at 60 Hz. Every preset uses variable bitrate (peaks up to 1.5x the average) with a keyframe every 2 seconds for WebRTC and every second for MPEG-TS, tuned with VMAF on gameplay; 720p60 averages 12 Mbit/s and uses less on calm scenes. The default for new installs is 720p60
- **Live stats** - viewers, bytes sent, encoder status in QAM
- **Auto-restart** - recovers from capture failures
- **No Desktop Mode required** - works entirely in Game Mode

## Install

### From Decky Plugin Store
Search for **Prysm** in the Decky plugin store (coming soon).

### Manual Install (one-liner)
```bash
curl -sL https://raw.githubusercontent.com/hostsrc/decky-prysm/main/install.sh | bash
```

### From ZIP
Download `Prysm-v0.3.0.zip` from [Releases](https://github.com/hostsrc/decky-prysm/releases), extract to `~/homebrew/plugins/`, restart Decky.

## Usage

1. Open a game on your Steam Deck or Steam Machine
2. Press **`...`** (QAM button)
3. Find **Prysm** in the plugin list
4. Choose **Method** (MPEG-TS or WebRTC) and **Quality**
5. Tap **Start Streaming**
6. Open the URL on any device on the same network (both methods use port 7770)

With WebRTC, **Engine** picks what serves it: **Rust (default)** or **MediaMTX (fallback)**. Which to pick, and what to try when the picture doesn't appear: [docs/STREAMING.md](docs/STREAMING.md). With the Rust engine, **Per-player streams (PartyDeck)** gives each PartyDeck player their own stream (`#p1`, `#p2`, …; see [docs/specs/native-pipewire-capture.md](docs/specs/native-pipewire-capture.md)). Tested on a Deck with stand-in players; real PartyDeck is tracked in [#22](https://github.com/hostsrc/decky-prysm/issues/22).

In the WebRTC viewer, keys `0` (screen), `1`-`8` (players), `g` (all), `f` (fullscreen) and `m` (mute) switch views.

### Watching from outside your home (Tailscale, NetBird)

Prysm has no password, so never forward its ports on your router. To watch from elsewhere, join the device to your [Tailscale](https://tailscale.com) or [NetBird](https://netbird.io) network. Both streaming methods and both WebRTC engines listen on every network interface, and the WebRTC engines offer the VPN address to the browser. While streaming, the QAM lists one URL per network: **Local network**, **Tailscale** (`tailscale0`) and **NetBird** (`wt0`), with the MagicDNS or NetBird name underneath when the `tailscale` or `netbird` command is installed.

Over a VPN your home upload speed is the limit; pick a lower quality preset if the picture stutters.

## Requirements

- **Steam Deck** or **Steam Machine** running SteamOS, or another Game Mode (gamescope-session) system such as **Bazzite**
- **Decky Loader** installed. On the **Steam beta** client, use Decky's **v4 pre-release**: Decky v3.x can't load its menu there (no Decky icon in the QAM). Install it with the official installer's pre-release option
- **FFmpeg** with VAAPI H.264 encoding (pre-installed on SteamOS)
- Game must NOT have `ENABLE_GAMESCOPE_WSI=0` in launch options

### Compatibility

| System | Status |
|--------|--------|
| SteamOS on Steam Deck | Tested on a Deck OLED with stable Steam + Decky 3.3.1 and with the Steam beta + Decky 4.0.0-pre2 (December 2026) |
| SteamOS on Steam Machine | Expected to work, not tested yet - reports welcome |
| Bazzite and other gamescope-session distros | Expected to work, not tested yet - reports welcome |

What v0.3.0 was tested with (December 2026):

| Area | Result |
|---|---|
| WebRTC + Rust, WebRTC + MediaMTX, MPEG-TS on a Deck OLED | 60 and 90 fps, 0 packets lost, laptop Chrome over 5 GHz Wi-Fi; the same at 60 fps on stable Steam + Decky 3.3.1 |
| 12-minute soak, 5 viewers (Rust) | Engine memory flat at 23–24 MB, CPU 10–11% of one core, capture never restarted |
| Keep awake while watched | With a viewer connected, Steam's suspend request is refused (stable Steam and beta); released within 3 s when nobody watches |
| Several viewers | 4 viewers at once on the Rust engine: each 59.7 fps, 0 lost; engine at 10% of one core, 23 MB |
| Opening the QAM while streaming | 5 times in a row: capture kept running, viewers stayed connected |
| Viewer device without internet | Both viewer pages load nothing from the internet |
| Per-player streams (PartyDeck) | 2 and 4 stand-in players (nested gamescope); real PartyDeck not yet |
| Tailscale / NetBird links | Stand-in network interfaces; real VPNs not yet |

### Known limitations

- **No password.** Anyone on the same network (or VPN) can open the viewer. Never forward its ports on your router.
- **First picture takes up to 2 s** on WebRTC (1 s on MPEG-TS): a new viewer waits for the next keyframe.
- **Per-player streams run at 30 fps**, and haven't been tested with real PartyDeck yet ([#22](https://github.com/hostsrc/decky-prysm/issues/22)).
- **HDR output** isn't supported ([#5](https://github.com/hostsrc/decky-prysm/issues/5)), and **only one display** can be streamed ([#6](https://github.com/hostsrc/decky-prysm/issues/6)).
- **Streaming during a demanding game** shares the GPU with it; the cost hasn't been measured yet.
- **While someone is watching, the Deck doesn't sleep**, not even from the power button (QAM: **Keep awake while watched**, on by default). Stop streaming, or turn the toggle off, to let it sleep.

Prysm finds the GPU that drives the screen by itself (it is not always `/dev/dri/card0`).
If it picks the wrong one, set `PRYSM_DRM_CARD` and `PRYSM_RENDER_NODE` (for example
`/dev/dri/card1` and `/dev/dri/renderD128`) in Decky Loader's environment.

### Troubleshooting

If streaming does not start, the error is shown in a toast and the logs are in `/tmp/prysm/`:
`server.log` and `ffmpeg.log` (MPEG-TS), `mediamtx.log`, `ffmpeg_rtsp.log` and `viewer.log` (WebRTC with MediaMTX), `engine.log` and `ffmpeg_webrtc.log` (WebRTC with the Rust engine), `pwcapture-p1.log`, `ffmpeg-p1.log` and so on (per-player streams). [docs/STREAMING.md](docs/STREAMING.md#troubleshooting) has a troubleshooting table.

## QAM Panel

```
PRYSM
┌─────────────────────────────┐
│ [Start Streaming]           │  ← one tap
│ Status: Ready               │
│ Method: MPEG-TS (~500ms)  ▾ │
│ Quality: 720p 30fps       ▾ │
└─────────────────────────────┘

When streaming:
┌─────────────────────────────┐
│ [Stop Streaming]            │
│ Status: Streaming           │
│ URL: http://192.168.1.50:.. │
│ Viewers: 1                  │
│ Sent: 56.2 MB              │
│ Encoder: Active · 720p30   │
└─────────────────────────────┘
```

## Performance

Tested on Steam Deck with Hades over WiFi and Ethernet:

| Metric | 720p30 | 1080p30 |
|--------|--------|---------|
| Bitrate | ~5 Mbps | ~8 Mbps |
| Decoded FPS | 29 fps | 29 fps |
| Dropped frames | <1% | ~4% |
| Buffer | 0.4s | 0.4s |
| CPU usage | <3% (VAAPI) | <3% (VAAPI) |

## Development

```bash
git clone https://github.com/hostsrc/decky-prysm.git
cd decky-prysm
pnpm install

make check                      # TypeScript typecheck + Python tests (needs pytest)
make build                      # frontend → dist/index.js
make dist                       # installable zip (downloads and checks MediaMTX)
make deploy DECK_IP=<device-ip> # build the zip and install it on a device over SSH
```

The Python tests run without a device: `uv run --with pytest pytest`, or
`pip install pytest && python3 -m pytest`. CI runs them with Python 3.11,
Decky Loader's version.

### How it fits together

- `main.py` is what Decky Loader loads. It only wires the QAM to the backend:
  each `async def` is a callable from `src/lib/backend.ts`.
- `py_modules/prysm/` holds the logic (Decky puts `py_modules/` on the import
  path). Start with `engine.py`: one pipeline class per streaming method.
- `server/stream_server.py` is the HTTP server viewers connect to on :7770,
  started as its own process by the engine.

### Project Structure
```
decky-prysm/
├── main.py                     # Decky entry point: QAM callables + stream monitor
├── py_modules/prysm/           # Backend logic, imported by main.py
│   ├── config.py               # Ports, stream names, quality presets, paths
│   ├── engine.py               # Start/watch/stop: MpegtsPipeline, WebRtcPipeline
│   ├── capture.py              # FFmpeg kmsgrab → VAAPI H.264 arguments
│   ├── devices.py              # Which GPU to capture from
│   ├── settings.py             # Saved choices, validated
│   └── discord.py              # Discord / Vesktop Go Live helper
├── server/
│   ├── stream_server.py        # :7770 - MPEG-TS server, or (--mode webrtc) viewer + WHEP relay
│   ├── mpegts_viewer.html      # MPEG-TS player page (mpegts.js)
│   └── viewer.html             # WebRTC multi-stream viewer
├── src/                        # QAM panel (TypeScript/React)
│   ├── index.tsx               # Plugin root
│   ├── components/
│   │   ├── ViewerPanel.tsx     # Streaming panel
│   │   └── DiscordPanel.tsx    # Discord Go Live panel
│   ├── hooks/usePrysmStatus.ts # Status polling + backend events
│   └── lib/backend.ts          # Typed backend callables
├── tests/                      # pytest suite (no device needed)
├── bin/mediamtx.yml            # MediaMTX config (WebRTC method; binary added at packaging)
├── scripts/
│   ├── package.sh              # The only place that knows the zip layout
│   └── fetch-mediamtx.sh       # MediaMTX download with a pinned checksum
├── research/                   # Experiments; partydeck_probe.sh for issue #1
├── backend/                    # Rust: engine/ (WebRTC engine, see docs/specs), Cargo workspace
├── install.sh                  # One-line installer (downloads the latest release)
├── Makefile                    # check / build / dist / deploy
└── LICENSE                     # GPL-3.0-or-later
```

## Roadmap

- [x] MPEG-TS streaming with mpegts.js viewer
- [x] WebRTC streaming: Rust engine (default), MediaMTX (fallback)
- [x] Multi-stream WebRTC viewer (single, grid, live switching)
- [ ] Per-player streams for PartyDeck split-screen (#1)
- [x] VAAPI hardware H.264 encoding
- [x] Quality presets (480p → 1440p60, native, up to 120 fps)
- [ ] HDR output (Steam Machine on an HDR TV): tone-map to SDR before encoding
- [ ] Choose the display when two are connected
- [x] Live stats in QAM
- [x] Auto-restart on capture failure
- [x] Decky Plugin Store distribution zip
- [ ] Audio streaming
- [ ] Native PipeWire capture (replace kmsgrab)
- [ ] Native Rust streaming engine
- [ ] QR code for mobile viewer
- [ ] Discord Go Live automation

## License

This project is licensed under the **GNU General Public License v3.0** (GPL-3.0).

The Decky Plugin Template portions are licensed under **BSD-3-Clause** (see full LICENSE file).

### What GPL-3.0 means for you

**If you just use Prysm** - do whatever you want, it's free.

**If you fork or modify Prysm** - you must:
- Keep the source code open (you can't make it proprietary)
- Include this same GPL-3.0 license
- State what you changed

**If you distribute Prysm** - same as above, plus you must provide the source code.

In short: you can use, study, modify, and share it freely - but you can't close-source it. Anything built on Prysm stays open.
