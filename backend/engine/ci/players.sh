#!/usr/bin/env bash
# Per-player streams end to end (docs/specs/native-pipewire-capture.md, R9), in the
# backend/pwcapture/ci image (headless PipeWire, GStreamer, ffmpeg with libx264):
#
#   two GStreamer test sources (stand-ins for gamescope, different sizes)
#   → prysm-engine --per-player: discovery, prysm-pwcapture | ffmpeg per player
#   → /api/streams lists p1 and p2 ready; FFmpeg killed → the pair restarts;
#     a source stopped → its stream goes, the other stays ready; it comes back
#     as the lowest free number; SIGTERM → no helper or FFmpeg left.
#
#   players.sh [ENGINE] [PWCAPTURE]     (default or "": build with cargo; relative paths are
#                                       from backend/)
#
#   docker build -t prysm-pwcapture-ci backend/pwcapture/ci
#   docker run --rm -v "$PWD:/src" -w /src prysm-pwcapture-ci backend/engine/ci/players.sh
set -euo pipefail
SELF=$(realpath "$0")
cd "$(dirname "$SELF")/../.."   # backend/

TARGET=${CARGO_TARGET_DIR:-$PWD/target}
ENGINE=${1:-}
PWC=${2:-}
if [ -z "$ENGINE" ]; then
    cargo build -p prysm-engine
    ENGINE=$TARGET/debug/prysm-engine
fi
if [ -z "$PWC" ]; then
    cargo build --release -p prysm-pwcapture
    PWC=$TARGET/release/prysm-pwcapture
fi
ENGINE=$(realpath "$ENGINE")
PWC=$(realpath "$PWC")

# Re-exec inside a private D-Bus session (WirePlumber wants one).
if [ -z "${PWC_IN_DBUS:-}" ]; then
    PWC_IN_DBUS=1 exec dbus-run-session -- "$SELF" "$ENGINE" "$PWC"
fi

WORK=$(mktemp -d)
export XDG_RUNTIME_DIR=$WORK/run
mkdir -m 700 "$XDG_RUNTIME_DIR"
PIDS=()
ENGINE_PID=
cleanup() {
    local rc=$?
    [ -n "$ENGINE_PID" ] && { kill "$ENGINE_PID" 2>/dev/null || true; }
    for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null || true; done
    wait 2>/dev/null || true
    if [ "$rc" -ne 0 ]; then
        echo "--- logs (exit $rc) ---"
        for f in "$WORK"/*.log "$WORK"/logs/*.log; do
            [ -f "$f" ] && { echo "--- $f"; tail -n 30 "$f"; }
        done
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }

echo "engine:    $ENGINE"
echo "pwcapture: $PWC"
echo "ffmpeg:    $(ffmpeg -hide_banner -version | sed -n 1p)"

pipewire >"$WORK/pipewire.log" 2>&1 & PIDS+=($!)
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/pipewire-0" ] && break; sleep 0.1; done
[ -S "$XDG_RUNTIME_DIR/pipewire-0" ] || fail "pipewire did not start"
wireplumber >"$WORK/wireplumber.log" 2>&1 & PIDS+=($!)

# start_source NAME WIDTH HEIGHT: a live 30 fps NV12 Video/Source node; sets SRC_PID.
start_source() {
    gst-launch-1.0 -q videotestsrc is-live=true pattern=ball \
        ! "video/x-raw,format=NV12,width=$2,height=$3,framerate=30/1" \
        ! pipewiresink "stream-properties=props,media.class=Video/Source,node.name=$1" \
        >"$WORK/gst-$1.log" 2>&1 &
    SRC_PID=$!
    PIDS+=("$SRC_PID")
}

# A is older than B, so discovery numbers A p1 and B p2 (process start time).
start_source prysm-player-a 640 400; A_PID=$SRC_PID
sleep 1.2
start_source prysm-player-b 320 240; B_PID=$SRC_PID

PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
NO_COLOR=1 "$ENGINE" --port "$PORT" --webrtc-udp-port 0 --capture none --stats-interval 0 \
    --per-player --pwcapture "$PWC" --player-parent '' --player-prefix '' \
    --player-encoder x264 --log-dir "$WORK/logs" \
    >"$WORK/engine.log" 2>&1 &
ENGINE_PID=$!

# wait_streams TIMEOUT EXPR [INVARIANT]: polls /api/streams until EXPR holds; INVARIANT
# must hold on every sample. Both are Python over s = {name: ready}.
wait_streams() {
    python3 - "$PORT" "$@" <<'PY'
import json, sys, time, urllib.request
port, timeout, expr = sys.argv[1], float(sys.argv[2]), sys.argv[3]
invariant = sys.argv[4] if len(sys.argv) > 4 else "True"
t0, s, samples = time.monotonic(), None, 0
while time.monotonic() - t0 < timeout:
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/streams", timeout=2) as r:
            s = {x["name"]: x["ready"] for x in json.load(r)["streams"]}
    except OSError:
        s = None
    if s is not None:
        samples += 1
        if not eval(invariant):
            sys.exit(f"invariant {invariant!r} broken after {time.monotonic() - t0:.1f} s: {s}")
        if eval(expr):
            print(f"  {expr}: after {time.monotonic() - t0:.1f} s ({samples} samples): {s}")
            sys.exit(0)
    time.sleep(0.2)
sys.exit(f"timeout: {expr!r} not true in {timeout} s; last {s}")
PY
}

stats() {
    curl -sf "http://127.0.0.1:$PORT/stats" | python3 -c '
import json, sys
st = json.load(sys.stdin)
print("  /stats:", ", ".join("%s ready=%s bytes=%d" % (k, v["ready"], v["bytes"]) for k, v in st["streams"].items()))'
}

echo "== two sources → p1 and p2 ready"
wait_streams 10 's.get("p1") and s.get("p2")' || fail "p1 and p2 not ready in 10 s"
grep -E 'p1: node [0-9]+ 640x400 nv12' "$WORK/engine.log" >/dev/null \
    || fail "p1 is not the older 640x400 source"
grep -E 'p2: node [0-9]+ 320x240 nv12' "$WORK/engine.log" >/dev/null \
    || fail "p2 is not the newer 320x240 source"
grep -E 'p[12]: node [0-9]+ [0-9]+x[0-9]+' "$WORK/engine.log" | sed 's/^.*INFO //; s/^/  /'
stats
B1=$(curl -sf "http://127.0.0.1:$PORT/stats" | python3 -c 'import json,sys; print(json.load(sys.stdin)["streams"]["p1"]["bytes"])')
sleep 2
B2=$(curl -sf "http://127.0.0.1:$PORT/stats" | python3 -c 'import json,sys; print(json.load(sys.stdin)["streams"]["p1"]["bytes"])')
echo "  p1: $(( (B2 - B1) * 8 / 2000 )) kbit/s of RTP over 2 s"
echo "  children of the engine: $(pgrep -P "$ENGINE_PID" -l | tr '\n' ' ')"
[ "$(pgrep -P "$ENGINE_PID" -c -x prysm-pwcapture)" -eq 2 ] || fail "expected 2 helpers"
[ "$(pgrep -P "$ENGINE_PID" -c -x ffmpeg)" -eq 2 ] || fail "expected 2 FFmpegs"

echo "== FFmpeg of p1 killed → the pair restarts"
FF1=$(pgrep -f 'rtp://127.0.0.1:5006\?' | head -n 1)
HELPER_BEFORE=$(pgrep -P "$ENGINE_PID" -x prysm-pwcapture | sort | tr '\n' ' ')
kill -9 "$FF1"
for _ in $(seq 50); do grep -q 'p1: ffmpeg exited' "$WORK/engine.log" && break; sleep 0.1; done
grep 'p1: ffmpeg exited' "$WORK/engine.log" | sed 's/^.*WARN //; s/^/  /'
for _ in $(seq 100); do
    [ "$(grep -cE 'p1: node [0-9]+ 640x400' "$WORK/engine.log")" -ge 2 ] && break
    sleep 0.1
done
[ "$(grep -cE 'p1: node [0-9]+ 640x400' "$WORK/engine.log")" -ge 2 ] || fail "p1 pair not restarted"
p1_bytes() { curl -sf "http://127.0.0.1:$PORT/stats" | python3 -c 'import json,sys; print(json.load(sys.stdin)["streams"]["p1"]["bytes"])'; }
B1=$(p1_bytes); sleep 1; B2=$(p1_bytes)
echo "  p1 RTP from the new pair: $B1 → $B2 bytes in 1 s"
[ "$B2" -gt "$B1" ] || fail "no RTP for p1 after the restart"
wait_streams 10 's.get("p1") and s.get("p2")' || fail "p1 not ready again"
HELPER_AFTER=$(pgrep -P "$ENGINE_PID" -x prysm-pwcapture | sort | tr '\n' ' ')
echo "  helpers before: $HELPER_BEFORE, after: $HELPER_AFTER"
[ "$HELPER_BEFORE" != "$HELPER_AFTER" ] || fail "p1's helper was not replaced"
[ "$(pgrep -P "$ENGINE_PID" -c -x prysm-pwcapture)" -eq 2 ] || fail "expected 2 helpers"

echo "== source B stopped → p2 removed, p1 stays ready"
kill "$B_PID"
wait_streams 10 '"p2" not in s' 's.get("p1")' || fail "p2 not removed, or p1 not ready meanwhile"
grep -E 'p2: (node [0-9]+ gone|removed)' "$WORK/engine.log" | sed 's/^.*INFO //; s/^/  /'
sleep 1
[ "$(pgrep -P "$ENGINE_PID" -c -x prysm-pwcapture)" -eq 1 ] || fail "expected 1 helper"
[ "$(pgrep -P "$ENGINE_PID" -c -x ffmpeg)" -eq 1 ] || fail "expected 1 FFmpeg"
stats

echo "== a new source → lowest free number, p2"
start_source prysm-player-c 480 270
wait_streams 10 's.get("p1") and s.get("p2")' 's.get("p1")' || fail "new player not live as p2"
grep -E 'p2: node [0-9]+ 480x270 nv12' "$WORK/engine.log" >/dev/null || fail "p2 is not the new source"

echo "== source A stopped → p1 removed, p2 stays"
kill "$A_PID"
wait_streams 10 '"p1" not in s' 's.get("p2")' || fail "p1 not removed, or p2 not ready meanwhile"

echo "== SIGTERM → engine exits, no helper or FFmpeg left"
CHILDREN=$(pgrep -P "$ENGINE_PID" | tr '\n' ' ')
echo "  engine children before: $CHILDREN"
T0=$(date +%s.%N)
kill -TERM "$ENGINE_PID"
for _ in $(seq 100); do kill -0 "$ENGINE_PID" 2>/dev/null || break; sleep 0.1; done
kill -0 "$ENGINE_PID" 2>/dev/null && fail "engine still running 10 s after SIGTERM"
set +e; wait "$ENGINE_PID"; RC=$?; set -e
ENGINE_PID=
echo "  engine exit $RC after $(python3 -c "import time; print(f'{time.time() - $T0:.2f}')") s"
[ "$RC" -eq 0 ] || fail "engine exit $RC"
LEFT=$(pgrep -x 'prysm-pwcapture|ffmpeg' -l || true)
for p in $CHILDREN; do kill -0 "$p" 2>/dev/null && LEFT="$LEFT pid $p"; done
[ -z "$LEFT" ] || fail "left behind: $LEFT"
echo "  no prysm-pwcapture or ffmpeg process left"
grep -E 'per-player streams stopped|shut down' "$WORK/engine.log" | sed 's/^.*INFO //; s/^/  /'

echo "== logs"
ls -l "$WORK/logs" | sed 1d | awk '{print "  " $5 " B " $9}'

echo "ok: per-player streams"
