---
spec: native-pipewire-capture
title: Native PipeWire capture in Rust (per-player PartyDeck streams)
status: approved
tracker: [R6, R7, R8, R9, R10, R11]
updated: 2026-12-14
approved_by: "Scai, 2026-12-14, T3 session: 'Approve both, commit docs; follow both specs until Implemented'"
inputs: [rust-engine-parity.md, ../../research/partydeck_probe.sh, ../../backend/engine/EXPERIMENT.md]
---

# Native PipeWire capture in Rust (per-player PartyDeck streams)

## 0. Summary

PartyDeck runs one nested gamescope per player (issue #1). **Every gamescope publishes its picture as a PipeWire video
node from startup**, so a root process can read each player's view directly, at the game's own resolution, without
kmsgrab, the portal or screen cropping. This spec adds a small Rust capture helper, `prysm-pwcapture`, that reads one
gamescope node. The Rust engine runs one helper plus one FFmpeg `h264_vaapi` encoder per player, and publishes them
as `p1`–`p8` on the streams from [rust-engine-parity.md](rust-engine-parity.md). **The design choice that matters
most:** v1 copies NV12 frames through a pipe into FFmpeg, a path already proven on a Deck, instead of zero-copy VA-API
from Rust, which is deferred. Size L, in three phases, gated on the owner's Deck probe.

## 1. Scope

### 1.1 Use cases
1. As a PartyDeck player, I open `http://<device>:7770/#p2` on my phone and see only my own view, at my game's
   resolution.
2. As the host, I open "All" on a TV or laptop and see every player side by side.
3. As the host, I turn on "Per-player streams" once; players appear and disappear as PartyDeck starts and stops
   instances, with no other steps.
4. As a developer, I run the helper against a test video node on any Linux machine, and CI does the same.

### 1.2 Out of scope
- Replacing kmsgrab for the whole screen (`screen`): possible with the main gamescope node, but listed under Later.
- Zero-copy DMA-BUF → VA-API: phase 3 (Later), once v1 works.
- Audio per player, input from viewers (controls), HDR (#5).
- The portal (`xdg-desktop-portal-gamescope`): not needed; a direct connection reads the node (§2).

## 2. What exists today

**In this repo.** [Fact]
- `research/partydeck_probe.sh` (`:140-150` per the research notes; added in #7) records every `Video/Source` node from
  `pw-dump`, as the user and as root, with `application.process.id` and the binary. Then it grabs one frame per node
  with `pipewiresrc` and records which plane kmsgrab picks. **Not run on a device yet** (memory:
  prysm-hardware-testing-pending).
- The April research code (`research/capture_daemon.py:36-121`, `research/pw_capture.c:131-134`) went through the
  portal. Commits `adf1b55b2`, `3f092492e` and `0fce793b2` concluded the node "only exists during a portal session",
  and they contradict each other on where it was visible. [Inference: they were probably run in Desktop Mode, where
  KDE's portal creates per-session nodes. Treat them as unreliable until the probe runs in Game Mode.]
- The engine side this plugs into: `p1`–`p8` names (`py_modules/prysm/config.py:23`), the viewer tabs and grid
  (`server/viewer.html:52-55`), and per-stream RTP ingest from [rust-engine-parity.md](rust-engine-parity.md) §3.1.
- PartyDeck's layout and launch order (from the issue #1 research, PartyDeck v0.8.5 `src/launch.rs:59-67`): instances
  start in player order, 0.5 s apart, each `gamescope -W w -H h`, optionally `--backend=sdl`. [Fact, from that
  research report]

**gamescope 3.17.1 (`1058731`), read in source on 2026-12-14.** [Fact]
- **Always on:** `src/main.cpp:1101-1105` calls `init_pipewire()` at startup for every backend. The stream is named
  `gamescope`, with `media.class=Video/Source` (`src/pipewire.cpp:700-703`), on the default PipeWire remote (`:694`).
- **Pull-driven:** frames are painted only while a consumer is connected, and on vblank
  (`steamcompmgr.cpp:11393-11396`).
- **Formats:** BGRx and NV12 (`pipewire.cpp:167-168`). The size is fixed to the output size, but a gamescope-specific
  `requested_size` lets the consumer ask for a downscale (`:72-94`). The framerate is variable (0/1, `:101`).
- **Buffers:** DMA-BUF only with the LINEAR modifier and a single plane (`:102`, `:127-131`, `:513-527`); otherwise
  MemFd (`:384`).
- `xdg-desktop-portal-gamescope` ScreenCast only reads that node's id over a Wayland protocol; it doesn't create a
  node (`screencast.rs:78-86`).

**Platform.** [Fact unless marked]
- **Root access:** PipeWire looks for its socket via `PIPEWIRE_RUNTIME_DIR`, then `XDG_RUNTIME_DIR`
  (`local-socket.c:49-53`). In 1.6.12, `module-access` in default (legacy) mode doesn't restrict by uid
  (`module-access.c:321-327`), so root on `/run/user/1000` is unrestricted. [The device's PipeWire version is
  unverified; one report shows 1.2.7 on SteamOS 3.7.15.]
- **Rust bindings:** the `pipewire` crate 0.10.1 (MSRV 1.80) links `libpipewire-0.3` through pkg-config and bindgen.
  `examples/streams.rs` is a video capture with `--target` (`:122-178`).
- **Encoding:** `h264_vaapi` fed by `pipewiresrc` is shown working on a Deck (finally-game-replay-recorder). The base
  SteamOS image lacks the GStreamer VA plugins (SteamOS#3200, 2026-12-13), so GStreamer would mean bundling plugins.

## 3. Design

### 3.1 Processes (per-player streams on)

```
prysm-engine (Rust, static musl; parity spec)
 ├─ for each player n (from discovery):
 │    prysm-pwcapture --node <id> --format nv12 --fps 30  ──stdout(raw NV12)──▶  ffmpeg -f rawvideo … h264_vaapi -f rtp :50xx
 │                                                                              └──▶ engine stream "p<n>" (RTP ingest)
 └─ discovery: `prysm-pwcapture list` every 2 s → JSON of gamescope nodes
```

- **Two binaries.** `prysm-pwcapture` links `libpipewire-0.3.so.0` dynamically, because the pipewire crate needs it.
  `prysm-engine` stays a static musl binary. A helper crash can't take down WebRTC, and the engine still runs on
  systems without PipeWire.
- **The engine supervises.** It spawns each helper and FFmpeg pair, connects helper stdout to FFmpeg stdin with an OS
  pipe (no copy through the engine), restarts a pair if either exits (backoff 0.5 s, then 5 s, as in
  `stream_server.py`), and adds or removes stream `p<n>` as players appear or leave.
- **Python's job** stays small: a setting `per_player_streams` (bool) passes `--per-player` to the engine. Only valid
  with `webrtc_engine = "rust"`.

### 3.2 Discovery and player numbering

- `prysm-pwcapture list` connects with `XDG_RUNTIME_DIR=/run/user/<DECKY_USER uid>`. It returns every node with
  `media.class=Video/Source` and `node.name` starting with `gamescope`, as JSON
  `[{id, serial, pid, binary, width, height}]`.
- **Which node is a player:** a node whose process has a `partydeck` process among its ancestors (`/proc/<pid>/stat`
  parent chain). The Game Mode compositor's node is never a player.
- **Player order:** by process start time (`/proc/<pid>/stat` field 22). PartyDeck starts instances in player order,
  0.5 s apart. If the probe (R6) shows a better key (an env var or an argument with the player index), use that.
- A stream keeps its number while its process lives. A restarted instance gets the lowest free number.

### 3.3 Capture helper (`prysm-pwcapture`)

| Item | v1 choice | Why |
|---|---|---|
| Connection | direct to the user's PipeWire, no portal | the node is public; the portal's remote hides nodes |
| Format | NV12 in MemFd (shared memory), fallback BGRx | FFmpeg `hwupload` takes NV12; NV12 over DMA-BUF probably fails gamescope's single-plane rule |
| Size | the node's size; optional `--max-height` sent as gamescope `requested_size` | lets gamescope downscale instead of the CPU |
| Frame pacing | write the latest frame every 1/fps (default 30), repeating it if nothing changed | gamescope sends frames only on change; FFmpeg's rawvideo input needs a constant rate |
| Output | raw NV12 frames on stdout; one JSON line with size and format on stderr at start | FFmpeg needs `-s WxH` before reading; the engine reads it from that line |
| Exit | non-zero if the node disappears; the engine restarts the pair | instance closed or crashed |

FFmpeg per player: `-f rawvideo -pix_fmt nv12 -s WxH -r 30 -i pipe:0 -vaapi_device <render> -vf
format=nv12,hwupload -c:v h264_vaapi -b:v <kbps> -g 30 -bf 0 -bsf:v dump_extra=freq=keyframe -f rtp
rtp://127.0.0.1:<port>?pkt_size=1200`. The render node comes from `devices.py`, passed in by Python as today.
Bitrate is 3 Mbit/s per player by default (§10).

### 3.4 UI

- **QAM:** a "Per-player streams (PartyDeck)" toggle under Engine, shown only when the method is WebRTC and the engine
  is Rust. When on, a status line reads "Players: 2" (from `/stats`).
- **Viewer:** nothing new. The `p1`–`p8` tabs, the grid and the `#p2` bookmarks already exist (`server/viewer.html`).

### 3.5 Background work, permissions, audit

n/a: no jobs, accounts or audit trail. The helper runs as root, like everything else the plugin starts (§4).

## 4. Security and privacy

- **Root reading the user's PipeWire:** the helper reads only nodes it is told to (`--node <id>`) and never writes
  to the graph. Discovery lists video sources only. Audio and microphone nodes are never opened.
- **Hostile input:** node properties are attacker-shaped strings from any client on the user's PipeWire. Parse them
  as data, never pass them to a shell, and bound the length of JSON fields.
- **Resource limits:** at most 8 players; per-player bitrate caps; the helper refuses frames larger than 3840x2160.
- **What viewers see:** each player's exact screen, including anything personal in their game. Per-player streams
  are off by default, and the QAM toggle says so.

## 5. Edge cases

| Case | What happens |
|---|---|
| PartyDeck not running | Discovery finds no player nodes; only `screen` exists |
| Player instance quits | Helper exits, the engine removes `p<n>`, and the viewer greys the tab ("not live") |
| Instance restarts | New node; gets the lowest free `p<n>` |
| Static screen (menu) | Gamescope sends no frames; the helper repeats the last one at 30 fps, so viewers stay live |
| Two players with the same size | Fine; ordered by start time |
| 4 players × 30 fps | NV12 960x600 ≈ 26 MB/s per player, ≈ 104 MB/s total through pipes [Inference]; CPU cost measured in R11 |
| GPU encoder sessions exhausted | FFmpeg fails to open `h264_vaapi`; the engine logs it, marks that player not live and retries with backoff |
| The probe shows nested instances don't publish nodes | Phase 1 stops; fall back to cropping the kmsgrab frame (issue #1 research, plan B) |

## 6. Alternatives considered

| Option | Why not (for v1) |
|---|---|
| Crop the kmsgrab frame per player | Works without PipeWire, but low resolution (640x400 per quadrant), depends on PartyDeck's layout, and overlays show. Kept as the fallback if R6 fails |
| GStreamer (`pipewiresrc ! vapostproc ! vah264enc`) | Zero-copy is possible, but SteamOS lacks the VA plugins (SteamOS#3200); bundling GStreamer is far bigger than one helper |
| Zero-copy: DMA-BUF (BGRx, LINEAR) imported into VA-API from Rust (cros-libva 0.0.13) | Pre-1.0, and we'd have to write SPS/PPS and rate control ourselves. Phase 3, once v1 proves the rest |
| Capture inside `prysm-engine` (one binary) | Forces dynamic linking and glibc matching on the whole engine; a PipeWire crash would take WebRTC down |
| Go through the portal | Its remote hides nodes, it needs a D-Bus session as the user, and it isn't required (§2) |

## 7. Build plan

Phase gates: **phase 1** (R6) must show per-instance nodes readable by root before phase 2 starts. **Phase 2**
(R7–R11) ships behind the toggle. **Phase 3** is listed under Later in ROADMAP.

| Slice | Tracker | What | Verified by |
|---|---|---|---|
| 1 | R6 🙋 | Owner runs `research/partydeck_probe.sh --long` in Game Mode during a 2-player PartyDeck session and sends the archive | Archive shows: the number of `gamescope` Video/Source nodes, their pids and parents, a root-side frame grab per node, formats |
| 2 | R7 | `backend/pwcapture/` crate with `list` subcommand; CI builds it in an Ubuntu 24.04 container (22.04's libpipewire 0.3.48 headers don't compile the pipewire crate 0.10; the binary needs only GLIBC_2.34 symbols and `libpipewire-0.3.so.0`) | CI: a headless PipeWire with a test video source (`gst-launch-1.0 videotestsrc ! pipewiresink`) shows up in `list` JSON |
| 3 | R8 | Helper capture: NV12/BGRx negotiation, frame pacing with repeats, raw output, size line on stderr | CI: capture 60 frames from the test source and check the frame count and size; a static source still yields 30 fps |
| 4 | R9 | Engine: discovery loop, helper + FFmpeg pairs per player, dynamic `p<n>` streams, restart with backoff (needs parity R2) | CI e2e: two test sources → `p1` and `p2` playing in headless Chrome (libx264 instead of VAAPI in CI); stopping one source greys `p2` and the other keeps playing |
| 5 | R10 | Python and QAM: `per_player_streams` setting and toggle; package `prysm-pwcapture` | pytest; packaged Decky-style e2e as in #8 |
| 6 | R11 🙋 | Owner tests on the Deck: PartyDeck with 2 and 4 players, phones on `#p1` and `#p2`, 15 min, `top` for CPU | Owner reports: each phone shows its player, recovery when an instance restarts, CPU and power by eye |

Merge order: R6 gate → R7 → R8 → R9 (after parity R2) → R10 (after parity R3) → R11.

## 8. Test plan

- **Unit (Rust):** discovery JSON parsing with hostile property values, player numbering (start time, lowest-free
  reuse), frame pacing (fake clock: repeats when idle, drops extra frames when the source is faster than fps).
- **Integration (CI, Linux):** headless PipeWire plus GStreamer `videotestsrc ! pipewiresink` as a stand-in for
  gamescope. Covers helper `list`, capture and pacing, and the full engine e2e into headless Chrome (as the
  EXPERIMENT.md harness).
- **Device:** R6 probe; R11 PartyDeck session. Nothing in CI proves gamescope itself behaves as its source says.

## 9. Rollout and operations

- Off by default (`per_player_streams = false`), and only offered with the Rust engine.
- Logs: `/tmp/prysm/pwcapture-p<n>.log` and `ffmpeg-p<n>.log`, kept small (warning level), since `/tmp` is RAM.
- Rollback: toggle off. The `screen` stream and the rest of the engine are unaffected.
- Packaging: `bin/prysm-pwcapture`, built by CI in the Ubuntu 24.04 container, about 0.7 MB (arm64 build measured; amd64 shown by CI).

## 10. Open questions (recommended defaults)

1. **Per-player bitrate and fps?** Default: 3 Mbit/s at 30 fps per player. Four players then total 12 Mbit/s, under
   one 1080p60 stream today (12 Mbit/s, `config.py:31`).
2. **Player order when the probe shows no explicit index?** Default: process start time, matching PartyDeck's
   0.5 s-apart launch order.
3. **Also capture `screen` from the main gamescope node instead of kmsgrab?** Default: no in v1. Add it as an
   opt-in after R11, since it could also sidestep kmsgrab's format-change crashes and plane issues (#6).
4. **Build container for the helper?** Decided in R7: Ubuntu 24.04. 22.04 was the first choice, but libspa 0.10.1
   does not compile against its 0.3.48 headers (`spa_video_info_raw.flags`, `spa_meta_first` missing). The binary
   still needs only GLIBC_2.34 and the stable `libpipewire-0.3.so.0` ABI, both older than SteamOS 3.x ships.

## Not verified while planning

- That nested gamescope instances under PartyDeck (`--backend sdl`, inside nested KWin) each publish a node, and with
  which properties. Gamescope's source says yes for every backend; R6 checks it on a device.
- That root's connection to `/run/user/1000` is unrestricted on the Deck's actual PipeWire version (read in 1.6.12
  source; the device may run 1.2.x).
- That NV12 MemFd negotiation succeeds with gamescope, and how frames arrive when the screen is static or vblank
  differs under the SDL backend.
- CPU, memory bandwidth and power for 4 concurrent pipe-fed `h264_vaapi` encoders on Van Gogh, and how many encode
  sessions the GPU allows.
- That a helper built on Ubuntu 24.04 against libpipewire 1.0.5 headers loads and works on SteamOS's libpipewire
  (it links only `libpipewire-0.3.so.0` and needs GLIBC_2.34; the Deck's PipeWire may be 1.2.x).
- That gamescope honours `requested_size` from a non-portal consumer.
- The PartyDeck facts (launch order, KWin nesting) come from the issue #1 research of v0.8.5; newer PartyDeck
  versions may differ.
