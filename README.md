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
  - **WebRTC** - lower latency ~200ms via MediaMTX, with a multi-stream viewer: pick a stream or show them all in a grid, switch live, bookmark one (`#p2`). Per-player streams for PartyDeck split-screen ([#1](https://github.com/hostsrc/decky-prysm/issues/1)) will appear there once capture for them lands
- **VAAPI hardware encoding** - H.264 on AMD GPU, near-zero CPU usage
- **Quality presets** - 480p30, 720p30, 720p60, 1080p30, 1080p60, 1440p60 and Native 60fps. The stream keeps the screen's aspect ratio (16:10 on the Deck, 16:9 on a TV) and is never upscaled, so 1080p on an 800p Deck streams at 800p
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
Download `Prysm-v0.2.1.zip` from [Releases](https://github.com/hostsrc/decky-prysm/releases), extract to `~/homebrew/plugins/`, restart Decky.

## Usage

1. Open a game on your Steam Deck or Steam Machine
2. Press **`...`** (QAM button)
3. Find **Prysm** in the plugin list
4. Choose **Method** (MPEG-TS or WebRTC) and **Quality**
5. Tap **Start Streaming**
6. Open the URL on any device on the same network (both methods use port 7770)

In the WebRTC viewer, keys `0` (screen), `1`-`8` (players), `g` (all), `f` (fullscreen) and `m` (mute) switch views.

## Requirements

- **Steam Deck** or **Steam Machine** running SteamOS, or another Game Mode (gamescope-session) system such as **Bazzite**
- **Decky Loader** installed
- **FFmpeg** with VAAPI H.264 encoding (pre-installed on SteamOS)
- Game must NOT have `ENABLE_GAMESCOPE_WSI=0` in launch options

### Compatibility

| System | Status |
|--------|--------|
| SteamOS on Steam Deck | Tested |
| SteamOS on Steam Machine | Expected to work, not tested yet - reports welcome |
| Bazzite and other gamescope-session distros | Expected to work, not tested yet - reports welcome |

Prysm finds the GPU that drives the screen by itself (it is not always `/dev/dri/card0`).
If it picks the wrong one, set `PRYSM_DRM_CARD` and `PRYSM_RENDER_NODE` (for example
`/dev/dri/card1` and `/dev/dri/renderD128`) in Decky Loader's environment.

### Troubleshooting

If streaming does not start, the error is shown in a toast and the logs are in `/tmp/prysm/`:
`server.log` and `ffmpeg.log` (MPEG-TS), `mediamtx.log`, `ffmpeg_rtsp.log` and `viewer.log` (WebRTC).

## QAM Panel

```
PRYSM
┌─────────────────────────────┐
│ [Start Streaming]           │  ← one tap
│ Status: Ready               │
│ Method: MPEG-TS (~500ms)  ▾ │
│ Quality: 720p 30fps       ▾ │
│ Audio: [on]                 │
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
# Clone
git clone https://github.com/hostsrc/decky-prysm.git
cd decky-prysm

# Install deps
pnpm install

# Build
make build

# Deploy to Steam Deck
make deploy DECK_IP=192.168.88.197

# Create distribution zip
make dist
```

### Project Structure
```
decky-prysm/
├── src/                        # Decky frontend (TypeScript/React)
│   ├── index.tsx               # Plugin root
│   ├── components/
│   │   └── ViewerPanel.tsx     # Main streaming panel
│   ├── hooks/
│   │   └── usePrysmStatus.ts   # Status polling
│   └── lib/backend.ts          # Typed backend callables
├── main.py                     # Decky Python backend
├── server/
│   ├── stream_server.py        # MPEG-TS server; --mode webrtc serves viewer.html + WHEP relay
│   └── viewer.html             # WebRTC multi-stream viewer
├── research/
│   └── partydeck_probe.sh      # Run on a device during a PartyDeck session (issue #1)
├── bin/
│   ├── mediamtx.yml            # MediaMTX WebRTC config
│   └── mediamtx                # MediaMTX binary (WebRTC mode, added by CI)
├── future/prysm-engine/        # Rust streaming engine (not used yet)
├── dist/index.js               # Built frontend bundle
├── plugin.json                 # Decky plugin metadata
├── package.json
├── Makefile                    # build/dist/deploy commands
├── install.sh                  # One-liner installer
└── LICENSE                     # GPL-3.0-or-later
```

## Roadmap

- [x] MPEG-TS streaming with mpegts.js viewer
- [x] WebRTC streaming via MediaMTX
- [x] Multi-stream WebRTC viewer (single, grid, live switching)
- [ ] Per-player streams for PartyDeck split-screen (#1)
- [x] VAAPI hardware H.264 encoding
- [x] Quality presets (480p → 1440p60, native)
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
