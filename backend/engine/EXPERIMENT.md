# Why the Rust engine showed a black screen (2026-12-14)

In April 2026 the Rust engine (`6d8cb6570`, `6d651fee6`) connected browsers over
WebRTC and sent about 16 Mbps, but the page stayed black. The commit message
blamed an RTP SSRC mismatch, and the engine was shelved after one fix attempt.
This experiment reran that exact WebRTC code on a Mac to find the real cause.

## Result

**The Rust relay worked. The viewer page unplugged the video.**

`assets/viewer-webrtc.html` asks for a video *and* an audio track. The engine
sends only video, so the browser fires two `track` events: video with one
stream, then audio with **no** stream. The handler did

```js
video.srcObject = evt.streams[0];
```

for both, so the audio event replaced the playing stream with `undefined`.
WebRTC had decoded every frame; the `<video>` element just had nothing attached.
The fix is to ignore non-video tracks (now in `assets/viewer-webrtc.html`).

## Measurements

Engine built from this branch, `PRYSM_TEST_SOURCE=1` (test pattern encoded by
libx264, H.264 High, no B-frames, 1 s GOP, 720p30 at 5 Mbps), headless Chrome on
the same Mac reading `RTCPeerConnection.getStats()` after 8 s:

| Run | Viewer page | Extra switches | `<video>` | Frames decoded | Packets lost | Largest RTP payload (first 5 packets logged) |
|---|---|---|---|---|---|---|
| A | original | none | **0x0, readyState 0** | 215 (1280x720) | 0 | 1460 |
| B | fixed | none | 1280x720, playing | 223 | 0 | 1460 |
| C | fixed | `PRYSM_RTP_PKT_SIZE=1200` | 1280x720, playing | 225 | 0 | 1188 |
| D | fixed | + `PRYSM_INBAND_PARAMS=1` | 1280x720, playing | 226 | 0 | not measured |
| E | fixed (embedded) | none | 1280x720, playing | 213 | 0 | not measured |

In run A the browser also reported two track events, `video streams=1` then
`audio streams=0`, and `video.srcObject` was `null`. That is the whole bug.

## The other suspects

- **SSRC / payload type mismatch** (the April guess): not a problem.
  `TrackLocalStaticRTP::write_rtp` rewrites both, as the code comment says.
- **Missing SPS/PPS** (decoder setup): not a problem with libx264, which repeats
  them in the stream itself. FFmpeg's SDP file (never read by the engine) has no
  `sprop-parameter-sets`. Whether `h264_vaapi` on the Deck behaves the same is
  untested; `PRYSM_INBAND_PARAMS=1` (`dump_extra`) is there for that.
- **Packet size**: no loss here, but this ran over loopback, whose MTU is 16 KB.
  On a real network a 1460-byte payload plus RTP, SRTP, UDP and IP headers is
  about 1510 bytes, over the usual 1500. `PRYSM_RTP_PKT_SIZE=1200` keeps it under;
  use it for any LAN test.
- **Profile**: the engine advertises High 4.0 (`640028`); Chrome negotiated High
  3.1 (`64001f`) from the default codecs and decoded fine. Safari is untested.

## Run it yourself

The runs above used the April engine. Since R2 the same check is:

```bash
cd backend && cargo build
./target/debug/prysm-engine --port 7801 --capture test --stream screen=5004 \
  --viewer ../server/viewer.html
# open http://localhost:7801/ in a browser
```

`--capture test` replaces `PRYSM_TEST_SOURCE=1` (still accepted), RTP packets
are capped at 1200 bytes by default (`PRYSM_RTP_PKT_SIZE` overrides it), and
`PRYSM_INBAND_PARAMS=1` still adds `dump_extra`.

The measuring scripts used for the table were not kept; `tests/e2e/rust_engine.sh`
is the permanent version (two streams, headless Chrome over the DevTools protocol).

## Not tested

The real Deck path (kmsgrab + `h264_vaapi`), a second device over Wi-Fi, Safari
and phones, audio, more than one viewer.
