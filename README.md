<p align="center">
  <img src="assets/prysm-banner.png" alt="Prysm" width="100%">
</p>

<p align="center">
  <strong>Stream your Steam Deck or Steam Machine screen to any browser.</strong><br>
  One tap in Game Mode, hardware encoding, no app needed on the other side.
</p>

<p align="center">
  <a href="https://github.com/hostsrc/decky-prysm/releases"><img src="https://img.shields.io/github/v/release/hostsrc/decky-prysm?style=flat-square" alt="Release"></a>
  <a href="https://github.com/hostsrc/decky-prysm/blob/main/LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square" alt="License: GPL-3.0"></a>
  <a href="https://github.com/hostsrc/decky-prysm/actions"><img src="https://img.shields.io/github/actions/workflow/status/hostsrc/decky-prysm/build.yml?style=flat-square&label=build" alt="Build"></a>
  <a href="https://hostsrc.com/discord"><img src="https://img.shields.io/badge/discord-join-5865F2?style=flat-square&logo=discord&logoColor=white" alt="Discord"></a>
</p>

<p align="center">
  <img src="assets/preview_viewer.png" alt="A Steam Deck screen playing in a browser through Prysm" width="100%">
</p>

<p align="center">
  <img src="assets/preview_qam_settings.png" alt="Prysm in the Quick Access Menu, ready to stream" width="32%">
  <img src="assets/preview_qam_live.png" alt="Prysm while streaming: link, viewers, sleep paused, encoder" width="32%">
  <img src="assets/preview_qam_more.png" alt="Quality, keep awake and help in the Prysm panel" width="32%">
</p>

Friends on the couch, your stream on the TV, or a second screen for yourself: open a link in any browser on
your network and watch the Deck live. Questions or ideas? Join us on [Discord](https://hostsrc.com/discord) or
open an [issue](https://github.com/hostsrc/decky-prysm/issues).

## Quick start

**You need** a Steam Deck or Steam Machine (or Bazzite) in Game Mode, with [Decky Loader](https://decky.xyz)
installed. On the **Steam beta** client, install Decky's **v4 pre-release**: Decky 3.x can't show its menu there.

**1. Install Prysm.** In Desktop Mode, open **Konsole** (or connect over SSH) and run:

```bash
curl -sL https://raw.githubusercontent.com/hostsrc/decky-prysm/main/install.sh | bash
```

It asks for your password once, because Decky's plugin folder belongs to root. SteamOS has no password by
default: if you never set one, run `passwd` first.

**2. Start streaming.** Back in Game Mode, press **`...`** (Quick Access) → **Decky** → **Prysm**:
- **Method:** pick **WebRTC** (lowest delay). New installs start on MPEG-TS, which works too.
- **Engine:** leave **Rust (default)**.
- **Quality:** **720p 60fps** suits most games; see [quality presets](docs/STREAMING.md#quality-presets).
- Tap **Start Streaming**.

**3. Watch.** Open the link Prysm shows (like `http://192.168.1.50:7770/`) on a phone, laptop or TV browser on the
same network. Several people can watch at once.

> Prysm has **no password**: anyone on your network can open the link. Never forward its ports on your router.
> To watch from elsewhere, use [Tailscale or NetBird](#watching-from-outside-your-home).

## Which method?

| | WebRTC + Rust (default engine) | WebRTC + MediaMTX (fallback) | MPEG-TS |
|---|---|---|---|
| Delay | lowest | lowest | a few hundred ms more |
| Several streams (PartyDeck players) | yes | screen only | screen only |
| Use it when | always, first | the Rust engine misbehaves | WebRTC is blocked (some school, work or hotel networks; old TV browsers) |

If the picture doesn't appear, try **Engine: MediaMTX**, then **Method: MPEG-TS**. The
[streaming guide](docs/STREAMING.md) has measurements, quality presets and a troubleshooting table, and the
**Help** section at the bottom of the Prysm panel opens it on the Deck.

## Features

- **One tap from Game Mode.** No Desktop Mode or app needed once installed.
- **Any browser.** Phones, laptops and smart TVs; the viewer pages load nothing from the internet.
- **Three ways to stream:** WebRTC with the Rust engine (default) or MediaMTX (fallback), or MPEG-TS.
- **Hardware H.264 encoding** on the GPU (VA-API), with presets from 480p30 to 1080p120 and 1440p60. The stream keeps the
  screen's shape and is never upscaled. 90 and 120 fps help on a 90 Hz Deck OLED or a 120 Hz TV.
- **Gameplay-tuned quality.** Variable bitrate gives fast action the bits it needs: in fast CS2 action the worst 5%
  of frames scored 91 instead of 72 (VMAF, 720p60). 720p60 averages 12 Mbit/s and uses less on calm scenes.
- **Several viewers and streams.** The WebRTC viewer shows one stream or all of them in a grid. With PartyDeck
  split-screen, each player can get their own stream (`#p1`, `#p2`, …; **Per-player streams**, Rust engine).
- **Sound.** Viewers hear what the Deck plays (**Stream audio**, on by default); they tap Unmute once.
- **Ready for OBS.** Add `http://<deck-ip>:7770/?clean` as a Browser Source to stream or record with sound on
  Twitch or YouTube. Link options fit the picture to your scene: `fit=cover|stretch`, `pos=top|bottom`,
  `bg=transparent`, `muted`; see [streaming and recording](docs/STREAMING.md#streaming-and-recording-obs-twitch-youtube).
- **Change quality while live.** Quality and Stream audio apply to a running stream; on WebRTC, viewers stay connected.
- **Keep awake while watched** (on by default). While someone is watching, Steam doesn't put the Deck to sleep.
- **Tailscale and NetBird links** next to the local one, when the Deck is on those networks.
- **Live status** in the panel: links, viewers, data sent, encoder. Capture restarts by itself if it fails.

## Watching from outside your home

Join the Deck to your [Tailscale](https://tailscale.com) or [NetBird](https://netbird.io) network, then start
streaming. Prysm shows one link per network: **Local network**, **Tailscale** and **NetBird**, with the MagicDNS or
NetBird name underneath when the `tailscale` or `netbird` command is installed. Open the matching link on a device
in the same VPN. Over a VPN your home upload speed is the limit; pick a lower quality preset if the picture
stutters.

## Update and uninstall

- **Update:** run the install command again. Your settings are kept.
- **Install a specific version:** download its zip from [Releases](https://github.com/hostsrc/decky-prysm/releases)
  and run `PRYSM_ZIP=./Prysm-vX.Y.Z.zip bash install.sh`, or extract it to `~/homebrew/plugins/` and restart
  Decky.
- **Uninstall:** in Decky's settings (gear icon) → **Plugins**, choose **Uninstall** next to Prysm.

## Compatibility

| System | Status |
|--------|--------|
| SteamOS on Steam Deck | Tested on a Deck OLED with stable Steam + Decky 3.3.1 and with the Steam beta + Decky 4.0.0-pre2 (December 2026) |
| SteamOS on Steam Machine | Expected to work, not tested yet; reports welcome |
| Bazzite and other gamescope-session distros | Expected to work, not tested yet; reports welcome |

Viewers tested: Chrome on a laptop, Safari on an iPhone and Chrome on Android, over home Wi-Fi.

<details>
<summary>What the current release was tested with</summary>

| Area | Result |
|---|---|
| WebRTC + Rust, WebRTC + MediaMTX, MPEG-TS on a Deck OLED | 60 and 90 fps, 0 packets lost, laptop Chrome over 5 GHz Wi-Fi; the same at 60 fps on stable Steam + Decky 3.3.1 |
| 12-minute soak, 5 viewers (Rust) | Engine memory flat at 23–24 MB, CPU 10–11% of one core, capture never restarted |
| Several viewers | 4 viewers at once on the Rust engine: each 59.7 fps, 0 lost; engine at 10% of one core, 23 MB |
| Keep awake while watched | With a viewer connected, Steam ignores its own suspend request (the screen stays on); with nobody watching, the Deck sleeps as usual |
| Opening the QAM while streaming | 5 times in a row: capture kept running, viewers stayed connected |
| Phones | iPhone (Safari) and Android (Chrome) play WebRTC + Rust smoothly |
| Sound | With a test tone playing on the Deck: Opus over WebRTC (Rust and MediaMTX, 50 packets/s, 0 lost) and AAC over MPEG-TS, video still at 60 fps; a `ffmpeg -c copy` recording has both |
| Viewer device without internet | Both viewer pages load nothing from the internet |
| Per-player streams (PartyDeck) | 2 and 4 stand-in players (nested gamescope); real PartyDeck not yet |
| Tailscale / NetBird links | Stand-in network interfaces; real VPNs not yet |

</details>

## Known limitations

- **No password.** Anyone on the same network (or VPN) can open the viewer.
- **First picture takes up to 2 s** on WebRTC (1 s on MPEG-TS): a new viewer waits for the next keyframe.
- **Sound includes voice chat**: viewers hear everything the Deck plays. Turn **Stream audio** off to stream
  video only. Per-player PartyDeck streams are video only.
- **Keep awake while watched also holds off the power button's sleep** while someone watches; stop streaming
  first, or turn the toggle off.
- **Per-player streams run at 30 fps**, and haven't been tested with real PartyDeck yet
  ([#22](https://github.com/hostsrc/decky-prysm/issues/22)).
- **HDR output** isn't supported ([#5](https://github.com/hostsrc/decky-prysm/issues/5)), and **only one display**
  can be streamed ([#6](https://github.com/hostsrc/decky-prysm/issues/6)).
- **Streaming during a demanding game** shares the GPU with it; the cost hasn't been measured yet.

## Troubleshooting

If streaming doesn't start, Prysm shows the error in a toast. The [troubleshooting table](docs/STREAMING.md#troubleshooting)
covers the common cases. The logs are in `/tmp/prysm/` on the device (cleared at reboot):

| Method | Logs |
|---|---|
| WebRTC + Rust | `engine.log`, `ffmpeg_webrtc.log`; per-player streams also `pwcapture-p1.log`, `ffmpeg-p1.log`, … |
| WebRTC + MediaMTX | `mediamtx.log`, `viewer.log`, `ffmpeg_rtsp.log` |
| MPEG-TS | `server.log`, `ffmpeg.log` |

- **A game streams black:** remove `ENABLE_GAMESCOPE_WSI=0` from its launch options.
- **Wrong GPU picked** (more than one GPU): set `PRYSM_DRM_CARD` and `PRYSM_RENDER_NODE` (for example `/dev/dri/card1`
  and `/dev/dri/renderD128`) in Decky Loader's environment.
- **No Decky icon in the Quick Access Menu** on the Steam beta: install Decky's v4 pre-release.

## How it works

```
Steam Deck / Steam Machine (Game Mode)
┌──────────────────────────────────────────────────────────────────┐
│  screen ─ kmsgrab ─┐                                             │
│  sound ─ PipeWire ─┴ FFmpeg: GPU H.264 (VA-API) + Opus/AAC       │
│                        │                                         │
│        ┌───────────────┼──────────────────────┐                  │
│        ▼               ▼                      ▼                  │
│  Rust engine      MediaMTX + relay       MPEG-TS server          │
│  WebRTC (default) WebRTC (fallback)      stream_server.py        │
│        ▲                                                         │
│  PartyDeck players ─ PipeWire ─ prysm-pwcapture ─ FFmpeg (#p1…)  │
│                                                                  │
│  Decky QAM panel: start/stop, settings, links, keep awake        │
└───────────────────────────┬──────────────────────────────────────┘
                            │  TCP 7770: viewer page and signalling
                            │  UDP 18189: WebRTC video and sound
                            ▼
              any browser on the network or VPN
```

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
`pip install pytest && python3 -m pytest`. CI runs them with Python 3.11, Decky Loader's version, and also
builds and tests the Rust programs in `backend/`.

- `main.py` is what Decky Loader loads. It only wires the QAM to the backend: each `async def` is a callable from
  `src/lib/backend.ts`.
- `py_modules/prysm/` holds the logic (Decky puts `py_modules/` on the import path). Start with `engine.py`: one
  pipeline class per streaming method.
- `backend/engine` is the Rust WebRTC engine; `backend/pwcapture` reads PartyDeck players from PipeWire.
- Plans and decisions live in [docs/](docs/): the [roadmap](docs/ROADMAP.md) and the [specs](docs/specs/).

```
decky-prysm/
├── main.py                     # Decky entry point: QAM callables, stream monitor, keep awake
├── py_modules/prysm/
│   ├── engine.py               # Start/watch/stop: MPEG-TS, MediaMTX and Rust pipelines
│   ├── capture.py              # FFmpeg kmsgrab → VA-API H.264 arguments, rate control
│   ├── config.py               # Ports, stream names, quality presets
│   ├── network.py              # Viewer links: local network, Tailscale, NetBird
│   ├── devices.py              # Which GPU to capture from
│   ├── settings.py             # Saved choices, validated
│   └── discord.py              # Discord Go Live helper (panel hidden)
├── server/
│   ├── stream_server.py        # MPEG-TS server, or the MediaMTX viewer + WHEP relay
│   ├── viewer.html             # WebRTC multi-stream viewer
│   ├── mpegts_viewer.html      # MPEG-TS player page
│   └── vendor/mpegts.js        # Bundled player (Apache-2.0)
├── backend/                    # Rust: engine/ (WebRTC), pwcapture/ (PipeWire)
├── src/                        # QAM panel (TypeScript/React)
│   ├── index.tsx               # Plugin root: events, keep awake
│   ├── components/             # ViewerPanel, HelpPanel
│   └── lib/                    # backend callables, links, keepAwake
├── tests/                      # pytest suite (no device needed)
├── docs/                       # Streaming guide, roadmap, specs
├── scripts/package.sh          # The only place that knows the zip layout
├── install.sh                  # One-line installer (downloads the latest release)
└── Makefile                    # check / build / dist / deploy
```

## Roadmap

- [x] MPEG-TS and WebRTC streaming, multi-stream viewer
- [x] Rust WebRTC engine (default), MediaMTX fallback
- [x] Quality presets up to 1080p120, gameplay-tuned encoding
- [x] Per-player streams for PartyDeck split-screen (#1), tested with stand-in players
- [x] Tailscale and NetBird links, keep awake while watched
- [x] Sound on every method, OBS-ready `?clean` view
- [ ] Stream straight to Twitch/YouTube from the Deck (stream key in the QAM)
- [ ] Real PartyDeck and VPN testing ([#22](https://github.com/hostsrc/decky-prysm/issues/22))
- [ ] HDR output (Steam Machine on an HDR TV): tone-map to SDR before encoding (#5)
- [ ] Choose the display when two are connected (#6)
- [ ] QR code for the viewer link
- [ ] Decky Plugin Store listing

## License

This project is licensed under the **GNU General Public License v3.0** (GPL-3.0). The Decky Plugin Template
portions are licensed under **BSD-3-Clause** (see the LICENSE file). The bundled mpegts.js is Apache-2.0
(`server/vendor/`).

**If you just use Prysm**, do whatever you want: it's free. **If you fork, modify or distribute it**, keep the source
open under the same GPL-3.0 license and say what you changed. Anything built on Prysm stays open.
