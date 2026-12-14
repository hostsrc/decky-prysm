---
spec: rust-engine-parity
title: Rust engine replaces MediaMTX and the WebRTC viewer server
status: approved
tracker: [R1, R2, R3, R4, R5]
updated: 2026-12-14
approved_by: "Scai, 2026-12-14, T3 session: 'Approve both, commit docs; follow both specs until Implemented'"
inputs: [../../backend/engine/EXPERIMENT.md, native-pipewire-capture.md]
---

# Rust engine replaces MediaMTX and the WebRTC viewer server

## 0. Summary

The WebRTC method today runs three processes: FFmpeg, MediaMTX (a 31 MB Go relay) and `stream_server.py --mode webrtc`
(viewer page + signalling relay). This spec replaces MediaMTX and that Python server with the Rust engine in
`future/prysm-engine`, which already delivers H.264 to Chrome over WebRTC (EXPERIMENT.md). **The one design choice:
in this step Rust takes over WebRTC and HTTP only.** FFmpeg stays a child of the Python engine, which keeps its
restart logic, and now sends RTP to Rust instead of RTSP to MediaMTX. Capture moves into Rust later
([native-pipewire-capture.md](native-pipewire-capture.md)). The Rust engine sits behind a setting until it passes the
same Deck tests. Size M: 4 PRs plus one owner test.

## 1. Scope

### 1.1 Use cases
1. As a viewer, I open `http://<device>:7770/` and get the same multi-stream page, tabs, grid and live switching as
   today, now served by the Rust engine.
2. As the owner, I switch one setting to try the Rust engine, and switch back if it misbehaves.
3. As a developer, I run the Rust engine on a Mac with a test pattern and check it in a browser, as in EXPERIMENT.md.
4. As a future PartyDeck user, my player streams `p1`–`p8` plug into the same engine without changes to the page
   (the capture side is the PipeWire spec).

### 1.2 Out of scope
- Capture without FFmpeg, and per-player capture: [native-pipewire-capture.md](native-pipewire-capture.md).
- The MPEG-TS method: unchanged; `stream_server.py` keeps serving it.
- Audio (README roadmap), HDR (#5), display picker (#6).
- Removing MediaMTX from the zip. Planned for R5 at first; the owner decided on 2026-12-14 to keep it as a selectable fallback (see the ROADMAP decisions table).

## 2. What exists today

**Shipped WebRTC path (Python + MediaMTX).** [Fact, read in this session]
- `py_modules/prysm/engine.py:192` `WebRtcPipeline`. `start()` (`:195`):
  - checks ports 7770, 8554, 8889 and 9997 (`:199`, `config.py:20`);
  - starts MediaMTX, then `stream_server.py --mode webrtc` (`:205`), then FFmpeg publishing
    `rtsp://127.0.0.1:8554/screen` (`:210`).
- `engine.py:219` `recover()` restarts only FFmpeg when only FFmpeg died. `:230` `stats()` reads MediaMTX's
  `/v3/paths/list`. `:238` `_start_capture()` waits for `screen` to be ready.
- `py_modules/prysm/capture.py:23` `capture_encode_args()` builds the kmsgrab + VAAPI arguments. Presets are in
  `config.py:31`; the aspect-preserving scale is `capture.py:12`.
- `server/stream_server.py` in `--mode webrtc`:
  - `GET /api/streams` (`:260`, shape from `summarize_paths` `:147`);
  - `POST /whep/{name}` (`:195`), relayed to MediaMTX, with `Location` rewritten to `/whep-session/{name}/whep/{id}`
    (`:206`);
  - `DELETE /whep-session/...` (`:211`);
  - names limited to `screen|p1..p8` (`config.py:23`, regexes `stream_server.py:49-51`).
- `server/viewer.html` uses only `GET /api/streams` (`:208`), `POST /whep/{name}` (`:84`) and `DELETE <Location>`
  (`:89`, `:120`). It treats every other part of the server as opaque.
- `bin/mediamtx.yml` listens on localhost except the WebRTC media port UDP 18189 (`:21`), allows only localhost
  (`:29`) and accepts `p1`–`p8` (`:45`).

**Rust engine (`future/prysm-engine`, state after PR #9).** [Fact]
- `src/main.rs:65` starts its own FFmpeg supervisor, `:68` the relay, `:71` the HTTP server.
- `src/server.rs`:
  - routes `/`, `/whep`, `/stats`, `/health` (`:71-75`);
  - **`CorsLayer::permissive()`** (`:76`);
  - binds `0.0.0.0:<port>` (`:79`);
  - viewer page from `--viewer-path`, falling back to `assets/viewer-webrtc.html` (`:66-67`).
- `src/webrtc_relay.rs`:
  - **one** `TrackLocalStaticRTP` named `prysm-screen` (`:62`, `:81`);
  - advertises High 4.0 (`:67`, `:187`) plus the default codecs (`:206`);
  - **Google STUN** (`:219`);
  - peers are pushed into a list (`:280`) and **never removed**; there is no DELETE.
- `src/capture.rs`:
  - fixed 16:9 presets (`:33-38`; Python fixed this in #4);
  - hardcoded `/dev/dri/card0` and `renderD128` (`:77`, `:81`; Python detects them since #3);
  - RTP in on UDP `127.0.0.1:5004` (`:19`, `:147`);
  - test switches `PRYSM_TEST_SOURCE`, `PRYSM_RTP_PKT_SIZE`, `PRYSM_INBAND_PARAMS` (`:43-49`).
- `src/stats.rs:24` holds the pipeline counters; `Cargo.toml` pins `webrtc = "0.12"`, `axum = "0.8"`, `tokio = "1"`.
- `future/prysm-engine-Makefile` cross-builds a static `x86_64-unknown-linux-musl` binary with `cargo zigbuild`.
  Commit `6d8cb6570` reported 4.8 MB for that binary [Fact, from the commit message; not re-measured].
- **CI never builds Rust.** `.github/workflows/build.yml` runs pytest, `pnpm typecheck` and packaging only.

**Measured (EXPERIMENT.md, 2026-12-14, Mac, loopback).** Chrome decoded 213–226 frames per 8 s at 1280x720 with
0 loss through this relay. `pkt_size=1200` capped payloads at 1188 bytes.

## 3. Design

### 3.1 Process layout (WebRTC method, `webrtc_engine = "rust"`)

```
Python engine (WebRtcPipeline)
 ├─ prysm-engine  --port 7770 --viewer server/viewer.html --stream screen=5004
 │     HTTP :7770 (viewer page, /api/streams, WHEP)   WebRTC media UDP :18189   RTP in 127.0.0.1:5004
 └─ ffmpeg  <capture_encode_args>  -bsf:v dump_extra=freq=keyframe  -f rtp rtp://127.0.0.1:5004?pkt_size=1200
```

- The Rust engine **does not start FFmpeg** in this mode. Its own supervisor (`capture.rs`) stays for standalone and
  dev use (`--capture test|kmsgrab`).
- **One UDP port per stream** (`--stream {name}={port}`, repeatable), so `p1`–`p8` add ports without changing the
  engine. The first port is 5004, then 5006, 5008, and so on (even numbers).
- **Decoder setup:** `dump_extra` makes FFmpeg repeat SPS/PPS before every keyframe, so a viewer who joins mid-stream
  can decode the next keyframe. Without feedback to FFmpeg, a new viewer waits at most one GOP (1 s, `-g fps`).

### 3.2 HTTP API (port 7770, same shapes as `stream_server.py --mode webrtc`)

| Method, path | Request | Response | Errors |
|---|---|---|---|
| `GET /` | — | `server/viewer.html` (path from `--viewer`) | 500 if the file is missing |
| `GET /api/streams` | — | `{"streams":[{"name","label","ready","viewers"}]}`, Screen first | — |
| `POST /whep/{name}` | `application/sdp` offer, ≤ 64 KB | 201, answer SDP, `Location: /whep-session/{name}/whep/{id}` | 404 unknown name, 400 empty or too large, 503 at the viewer cap |
| `DELETE /whep-session/{name}/whep/{id}` | — | 200 | 404 unknown session |
| `GET /stats` | — | `{"clients","total_bytes","capture_alive","streams":{name:{...}}}` | — |
| `GET /health` | — | `ok` | — |

- `name` matches `screen|p[1-8]`, the same rule as `config.py:23`. `{id}` is a random 128-bit hex value.
- `ready` is true when RTP for that stream arrived in the last 2 s. `capture_alive` means `screen` is ready.
- No auth: same as today, LAN-only (§4).

### 3.3 Engine internals

- **Stream registry:** `name → { track: TrackLocalStaticRTP, last_packet: Instant, bytes }`. One track per stream,
  shared by all its viewers (`write_rtp` fans out). The track id is `{name}`, its stream id `prysm-{name}`.
- **Session map:** `id → (name, RTCPeerConnection)`. Closed on DELETE, on peer state `failed`/`closed`, or 30 s
  after `disconnected`. Cap: 16 sessions in total (default, §10).
- **ICE:** no STUN servers (LAN only; also stops every viewer from contacting Google). All media goes through one
  UDP port, 18189, through webrtc-rs's muxed UDP setting, so one firewall rule covers it, as with MediaMTX today.
- **Codecs:** register only H.264, `packetization-mode=1`. The profile comes from the browser's offer: the experiment
  showed Chrome negotiates `64001f` and decodes High-profile video.
- **CORS:** drop `CorsLayer::permissive()`; the page is same-origin.

### 3.4 Python side

- New setting `webrtc_engine`: `"mediamtx"` (default) or `"rust"` (`py_modules/prysm/settings.py` SCHEMA).
- `WebRtcPipeline` with `rust`:
  - checks ports 7770 and 5004;
  - starts `bin/prysm-engine` and waits for `/api/streams`;
  - starts FFmpeg with `capture_encode_args()` plus `-bsf:v dump_extra=freq=keyframe -f rtp …?pkt_size=1200`;
  - `stats()` reads `/stats`;
  - `recover()` is unchanged: only FFmpeg is restarted.
- QAM: an "Engine" dropdown under Method, shown only for WebRTC: "MediaMTX" / "Rust (experimental)".
- **Packaging:** `scripts/package.sh` adds `bin/prysm-engine` when given one. CI builds it (R1) and passes it in.

### 3.5 Background work, permissions, audit

n/a: no jobs, accounts or audit trail in this plugin.

## 4. Security and privacy

- **Hostile input:** SDP offers (size-capped, parsed by webrtc-rs), stream names (allow-list), session ids (lookup
  only).
- **RTP ingest** binds `127.0.0.1` only, so nobody on the LAN can inject video. Today MediaMTX enforces this with
  `authInternalUsers`; here it comes from the bind address.
- **Resource limits:** 16 sessions in total and 64 KB offers. A peer that never connects is dropped after 30 s.
- **No third-party traffic:** STUN is removed.
- **Personal data:** none stored. Viewer IPs appear only in logs under `/tmp/prysm` (RAM, cleared on reboot).

## 5. Edge cases

| Case | What happens |
|---|---|
| Viewer joins between keyframes | Black until the next keyframe, ≤ 1 s with `-g fps`; SPS/PPS repeat via `dump_extra` |
| FFmpeg restarts (Gamescope format change) | Track stays; RTP resumes; `ready` false for < 2 s; viewers keep their session |
| Rust engine crashes | `check_and_recover` sees it dead and restarts the whole pipeline (`engine.py`, same as MediaMTX dying today) |
| 17th viewer | `503` from `POST /whep`; the viewer page shows "Waiting for stream…" and retries every 2 s |
| Tab closed without DELETE | Peer goes `disconnected`, then is removed after 30 s |
| Port 5004 or 7770 taken | `ensure_ports_free` refuses to start, as today |
| Safari / iOS | Unknown: Safari is stricter about H.264 profiles. Test in R4 |

## 6. Alternatives considered

| Option | Why not |
|---|---|
| Do nothing; keep MediaMTX | Works today. But it is a 31 MB third-party binary to pin and patch, and it can't host native PipeWire capture. The owner chose Rust (ROADMAP Decisions, 2026-12-14) |
| Rust also takes over FFmpeg supervision now | Doubles the change: Python's recovery is tested (54 tests) and Deck-sensitive. Move it with capture, in the PipeWire spec |
| Hand whole H.264 frames to webrtc-rs (`TrackLocalStaticSample`) instead of forwarding RTP | Needs a depacketizer, or FFmpeg writing Annex-B to a pipe. Forwarding RTP is proven in EXPERIMENT.md; revisit with native capture, which produces frames |
| Keep `stream_server.py` as the HTTP front and relay to Rust | Two hops for signalling and one more process, for no gain once Rust speaks the same API |

## 7. Build plan

| Slice | Tracker | What | Verified by |
|---|---|---|---|
| 1 | R1 | Move `future/prysm-engine` to `backend/` (Decky's place for compiled backends, per the store review in `e3ed3f00b`). CI: `cargo fmt --check`, `clippy -D warnings`, `cargo test`, and a musl release build uploaded as an artifact. No behaviour change | CI green; `file prysm-engine` says statically linked; size noted in the PR |
| 2 | R2 | Engine: stream registry, `--stream`, the §3.2 API, session map with cleanup and cap, no STUN, UDP mux on 18189, no permissive CORS, serves `server/viewer.html` | `cargo test` for routes, name validation, sessions and cap. Committed e2e (`tests/e2e/rust_engine.sh`): FFmpeg `testsrc2` → engine → headless Chrome over CDP shows `#screen` and `#p1` playing, DELETE frees the session, 0 loss. Runs in CI |
| 3 | R3 | Python: `webrtc_engine` setting, `WebRtcPipeline` Rust branch, the RTP FFmpeg arguments, QAM dropdown, `package.sh` includes the binary | pytest (fake engine plus real-binary pipeline tests); the packaged Decky-style e2e from #8 with `webrtc_engine=rust` |
| 4 | R4 🙋 | Owner tests on the Deck: both engines, 720p60 and native60, a phone and a laptop over Wi-Fi, 10 min each, QAM opened to force format changes | Owner reports: plays, recovers, latency by eye, CPU in `top` |
| 5 | R5 | Default `webrtc_engine = "rust"`; MediaMTX stays as a fallback users can select (owner, 2026-12-14; it was to be removed here) | Same e2e plus pytest; [STREAMING.md](../STREAMING.md) guide |

Merge order: R1 → R2 → R3 → R4 → R5. R2 depends on R1's CI; R3 depends on R2's API.

## 8. Test plan

- **Unit (Rust):** stream-name allow-list, session-id parsing, the cap, `ready` timing (fake clock), `/api/streams`
  ordering (Screen first, as `summarize_paths`).
- **Integration (Rust, CI):** the EXPERIMENT.md harness made permanent. FFmpeg test pattern → engine → headless Chrome
  reading `getStats()`. Assert frames decoded > 0, video playing, 0 loss, two streams at once, DELETE frees.
- **Python:** pytest with a fake `prysm-engine` (like the fake MediaMTX in `tests/test_stream_server.py`), plus one
  test with the real binary when it exists (skipped otherwise).
- **Device (R4):** see §7.

## 9. Rollout and operations

- Ships off by default (`webrtc_engine = "mediamtx"`); old settings files get the default (`settings.py` drops
  unknown keys, keeps valid ones).
- Rollback: switch the setting back, or reinstall the previous release.
- Logs: `/tmp/prysm/engine.log` (Rust), `ffmpeg_rtsp.log` renamed to `ffmpeg_webrtc.log` (README troubleshooting
  updated).
- The release workflow builds the musl binary the same way as CI (R1).

## 10. Open questions (recommended defaults)

1. **Show the Engine dropdown in the QAM, or keep it hidden?** Default: show it for WebRTC only, labelled
   "Rust (experimental)", so the owner can test on the Deck without SSH.
2. **Viewer cap?** Default: 16 sessions in total. Grid view opens one per stream, so 2 viewers × 8 streams fit.
3. **Directory name `backend/`?** Default: yes, Decky's convention for compiled backends (`e3ed3f00b`), replacing
   `future/`.
4. **Keep the standalone FFmpeg supervisor in Rust?** Default: yes, for dev and test (`--capture test`). The plugin
   doesn't use it until the PipeWire spec.

## Not verified while planning

- That webrtc-rs 0.12 offers a muxed single-UDP-port mode that works for several peers on 18189 (the API exists in
  Pion; the Rust port's equivalent was not checked).
- That `h264_vaapi` → `-f rtp` with `dump_extra` puts SPS/PPS in-band and Chrome decodes it (only libx264 was tested).
- The musl static build of webrtc 0.12 + ring still works with Rust 1.99, and its size today (4.8 MB was from April).
- Safari/iOS playback of this stream.
- That removing STUN keeps LAN connections working when the viewer uses a VPN or several interfaces.
- That `pkt_size=1200` avoids loss on a real Wi-Fi link (only loopback was measured).
