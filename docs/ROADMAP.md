# Prysm roadmap and decisions

Last updated: 2026-12-14. Owner decisions, and the tracker for what comes next. Detailed designs live in
[specs/](specs/).

## Goal

Prysm streams a SteamOS screen (Steam Deck, Steam Machine) to any browser on the LAN, one tap from the QAM. Next:
move the streaming engine to Rust, then stream **each PartyDeck player separately** (issue #1).

### Definition of done for the Rust engine

1. On a Steam Deck, the WebRTC method with the Rust engine plays on a phone and a laptop over Wi-Fi for 10 minutes,
   and survives opening the QAM (format change). Owner-checked (R4).
2. CI builds, tests and packages the Rust binaries (R1). Rust is the default WebRTC engine; MediaMTX stays in the zip as
   a fallback users can pick, explained in [STREAMING.md](STREAMING.md) (R5; owner decision 2026-12-14).
3. In a 2-player PartyDeck session, each phone shows its own player at the game's resolution (R11).

## Decisions (owner)

| Topic | Decision |
|---|---|
| Streaming engine | Move to Rust, step by step: first replace MediaMTX and the WebRTC viewer server, then capture. Keep the Python/MediaMTX path until the Rust engine passes the same Deck tests ([rust-engine-parity](specs/rust-engine-parity.md)) (2026-12-14) |
| Discord Go Live | Keep the code (`py_modules/prysm/discord.py`), keep the QAM panel hidden (2026-12-14) |
| MediaMTX exposure | Only the device may publish; RTSP, signalling and API on localhost (#8) (2026-12-14) |
| Repo history | Rust build output purged from all history; backup bundle kept outside the repo (2026-12-14) |
| Platforms | Steam Deck tested; Steam Machine and Bazzite "expected to work, not tested" (#3, #4) (2026-12-14) |
| Merging | Rebase-merge, linear history; release by tagging `v<package.json version>` (2026-12-14) |
| WebRTC engine default | Rust is the default WebRTC engine. MediaMTX stays in the zip as a fallback users can select, with a user guide ([STREAMING.md](STREAMING.md)); it is no longer planned for removal (2026-12-14) |
| Rust specs | [rust-engine-parity](specs/rust-engine-parity.md) and [native-pipewire-capture](specs/native-pipewire-capture.md) approved, with their §10 defaults; build them to the end, stopping only at owner steps (2026-12-14) |

## Release tracker: Rust engine and per-player streams

Status: ✅ done · 🔄 an agent is working on it · ⏳ next · 🙋 needs the owner · ⛔ blocked.

| # | Task | Spec | Status |
|---|---|---|---|
| R1 | Rust engine moves to `backend/`; CI runs fmt, clippy, tests and a static musl build | [rust-engine-parity §7](specs/rust-engine-parity.md) | ✅ #11: static-pie musl binary 5.2 MB |
| R2 | Engine: multi-stream registry, the same HTTP API as today, sessions with cleanup, no STUN, one UDP port; CI browser e2e | [rust-engine-parity §7](specs/rust-engine-parity.md) | ✅ 17 Rust tests; e2e: screen + p1 decode, 0 lost, DELETE frees the session |
| R3 | Python: `webrtc_engine` setting and QAM "Engine" dropdown; FFmpeg sends RTP to Rust; binary in the zip | [rust-engine-parity §7](specs/rust-engine-parity.md) | ✅ 60 tests incl. the real engine with FFmpeg and recovery; zip carries `bin/prysm-engine` |
| R4 | Deck test of both engines, phone and laptop over Wi-Fi | [rust-engine-parity §7](specs/rust-engine-parity.md) | 🙋 Laptop over Wi-Fi passed on a Deck OLED through the plugin (2026-12-14): both engines 0 lost at 60 and 90 fps after #17. Phones, Safari, QAM format change and a real game: #22 |
| R5 | Rust becomes the default WebRTC engine; MediaMTX stays as a selectable fallback (owner, 2026-12-14) | [rust-engine-parity §7](specs/rust-engine-parity.md) | ✅ default switched, guide in [STREAMING.md](STREAMING.md); saved choices kept |
| R6 | Run `research/partydeck_probe.sh --long` in Game Mode with 2 PartyDeck players; gate for R7–R11 | [native-pipewire-capture §7](specs/native-pipewire-capture.md) | 🙋 |
| R7 | `prysm-pwcapture list`: find gamescope nodes as root; CI with a headless PipeWire | [native-pipewire-capture §7](specs/native-pipewire-capture.md) | ✅ built ahead of R6 (owner: build to the end); Ubuntu 24.04, needs GLIBC_2.34 + libpipewire-0.3; finds a test source in CI. Gamescope nodes unverified until R6 |
| R8 | Helper capture: NV12 negotiation, frame pacing, raw output | [native-pipewire-capture §7](specs/native-pipewire-capture.md) | ✅ 24 unit tests; 30 fps source → 58/60 frames in 2 s, static source → 30.0 fps by repeats. Known: judder when source and output rates match (clock drift) |
| R9 | Engine runs helper + FFmpeg per player as `p1`–`p8`; CI e2e with two sources | [native-pipewire-capture §7](specs/native-pipewire-capture.md) | ✅ `--per-player`; CI: two test sources → `p1`/`p2` ready in 0.2 s, a stopped source's stream removed in under 2 s, no processes left after SIGTERM. The e2e checks `/api/streams` and RTP bytes, not Chrome playback; PartyDeck process tree unverified until R6 |
| R10 | Python and QAM "Per-player streams" toggle; helper in the zip | [native-pipewire-capture §7](specs/native-pipewire-capture.md) | ✅ setting `per_player_streams` (strict bool) → engine `--per-player`; QAM toggle and "Players" count; zip and release carry `bin/prysm-pwcapture` |
| R11 | Deck test with PartyDeck, 2 and 4 players | [native-pipewire-capture §7](specs/native-pipewire-capture.md) | 🙋 |

Order: R1 → R2 → R3 → R4 → R5. R6 can run any time; R7–R8 need R6, R9 needs R2, R10 needs R3.

## Later

| Task | Why later |
|---|---|
| Zero-copy capture: gamescope DMA-BUF (BGRx, LINEAR) into VA-API from Rust | v1 pipes NV12 into FFmpeg first ([native-pipewire-capture §6](specs/native-pipewire-capture.md)) |
| `screen` from the main gamescope node instead of kmsgrab | After R11; may also avoid kmsgrab's format-change crashes |
| HDR output (#5), display picker (#6) | Need a Steam Machine and an HDR TV |
| Audio | Not designed yet |

## Not doing

- GStreamer for capture: SteamOS lacks its VA plugins, and bundling it is larger than one helper (2026-12-14).
- The xdg-desktop-portal route: its remote hides nodes, and a direct connection reads gamescope's node (2026-12-14).
