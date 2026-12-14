#!/usr/bin/env bash
# End-to-end check of the Rust engine (docs/specs/rust-engine-parity.md, R2):
# two FFmpeg test-pattern publishers → prysm-engine → headless Chrome on the
# real viewer page (server/viewer.html). See probe.mjs for what is asserted.
#
# Needs: cargo, ffmpeg with libx264, Node 22+, Google Chrome.
# Env: ENGINE (prebuilt binary), CHROME (browser path), PORT (HTTP, 7781),
#      WEBRTC_UDP_PORT (18189).
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
PORT=${PORT:-7781}
UDP=${WEBRTC_UDP_PORT:-18189}
WORK=$(mktemp -d)
PIDS=()

cleanup() {
  for pid in "${PIDS[@]:-}"; do [ -n "$pid" ] && kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
  echo "FAIL: $*" >&2
  echo "--- engine log (last 40 lines) ---" >&2
  tail -n 40 "$WORK/engine.log" >&2 || true
  exit 1
}

if [ -z "${CHROME:-}" ]; then
  for c in "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
           "$(command -v google-chrome || true)" "$(command -v google-chrome-stable || true)" \
           "$(command -v chromium || true)"; do
    if [ -n "$c" ] && [ -x "$c" ]; then CHROME=$c; break; fi
  done
fi
[ -n "${CHROME:-}" ] || fail "Google Chrome not found; set CHROME"

if [ -z "${ENGINE:-}" ]; then
  (cd "$ROOT/backend" && cargo build --quiet)
  ENGINE="$ROOT/backend/target/debug/prysm-engine"
fi

echo "engine: $ENGINE"
echo "chrome: $CHROME"
echo "ffmpeg: $(ffmpeg -hide_banner -version | head -n 1)"

"$ENGINE" --port "$PORT" --webrtc-udp-port "$UDP" \
  --stream screen=5004 --stream p1=5006 \
  --viewer "$ROOT/server/viewer.html" --stats-interval 0 >"$WORK/engine.log" 2>&1 &
PIDS+=($!)

for _ in $(seq 50); do
  curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null 2>&1 && break
  sleep 0.2
done
curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null || fail "engine did not start"

publish() { # size port
  ffmpeg -hide_banner -loglevel error -nostdin -re \
    -f lavfi -i "testsrc2=size=$1:rate=30" \
    -c:v libx264 -profile:v high -preset ultrafast -tune zerolatency \
    -bf 0 -g 30 -pix_fmt yuv420p -b:v 2M \
    -f rtp "rtp://127.0.0.1:$2?pkt_size=1200" >"$WORK/ffmpeg-$2.log" 2>&1 &
  PIDS+=($!)
}
publish 1280x720 5004
publish 640x360 5006

ready() {
  curl -fsS "http://127.0.0.1:$PORT/api/streams" | node -e '
    let s = ""; process.stdin.on("data", (d) => (s += d)).on("end", () => {
      const live = JSON.parse(s).streams.filter((x) => x.ready).map((x) => x.name);
      process.exit(live.includes("screen") && live.includes("p1") ? 0 : 1);
    });'
}
for _ in $(seq 50); do ready && break; sleep 0.2; done
ready || fail "streams not ready: $(curl -fsS "http://127.0.0.1:$PORT/api/streams")"
echo "api/streams: $(curl -fsS "http://127.0.0.1:$PORT/api/streams")"

node "$ROOT/tests/e2e/probe.mjs" --base "http://127.0.0.1:$PORT" --chrome "$CHROME" --streams screen,p1 \
  || fail "probe failed"
echo "stats: $(curl -fsS "http://127.0.0.1:$PORT/stats")"
