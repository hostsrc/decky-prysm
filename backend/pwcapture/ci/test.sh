#!/usr/bin/env bash
# Integration test for prysm-pwcapture against a real, headless PipeWire.
# Runs inside the ci/Dockerfile image (needs pipewire, wireplumber, dbus, gst-launch-1.0
# with pipewiresink). A GStreamer test source stands in for gamescope (spec §8).
#
#   test.sh [path/to/prysm-pwcapture]
set -euo pipefail

BIN=${1:-${CARGO_TARGET_DIR:-$(dirname "$0")/../../target}/release/prysm-pwcapture}
BIN=$(realpath "$BIN")
[ -x "$BIN" ] || { echo "binary not found: $BIN" >&2; exit 1; }

# Re-exec inside a private D-Bus session (WirePlumber wants one).
if [ -z "${PWC_IN_DBUS:-}" ]; then
    PWC_IN_DBUS=1 exec dbus-run-session -- "$0" "$BIN"
fi

WORK=$(mktemp -d)
export XDG_RUNTIME_DIR=$WORK/run
mkdir -m 700 "$XDG_RUNTIME_DIR"
PIDS=()
cleanup() {
    local rc=$?
    for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null || true; done
    wait 2>/dev/null || true
    if [ "$rc" -ne 0 ]; then
        echo "--- logs (exit $rc) ---"
        tail -n 20 "$WORK"/*.log 2>/dev/null || true
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }

pipewire >"$WORK/pipewire.log" 2>&1 & PIDS+=($!)
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/pipewire-0" ] && break; sleep 0.1; done
[ -S "$XDG_RUNTIME_DIR/pipewire-0" ] || fail "pipewire did not start"
wireplumber >"$WORK/wireplumber.log" 2>&1 & PIDS+=($!)

# start_source NAME FRAMERATE: a live NV12 640x400 Video/Source node.
start_source() {
    gst-launch-1.0 -q videotestsrc is-live=true pattern=ball \
        ! "video/x-raw,format=NV12,width=640,height=400,framerate=$2" \
        ! pipewiresink "stream-properties=props,media.class=Video/Source,node.name=$1" \
        >"$WORK/gst-$1.log" 2>&1 &
    PIDS+=($!)
}

# node_id NAME: waits for the node to show up in `list --name-prefix ''`, prints its id.
node_id() {
    local out id
    for _ in $(seq 50); do
        out=$("$BIN" list --name-prefix '')
        id=$(python3 -c '
import json, sys
for n in json.loads(sys.argv[1]):
    if n["node_name"] == sys.argv[2]:
        print(n["id"]); break' "$out" "$1")
        if [ -n "$id" ]; then echo "$id"; return; fi
        sleep 0.1
    done
    echo "list output: $out" >&2
    fail "node $1 not listed"
}

echo "== list"
start_source prysm-test-30 30/1
ID30=$(node_id prysm-test-30)
LIST=$("$BIN" list --name-prefix '')
echo "list --name-prefix '': $LIST"
python3 - "$LIST" "$ID30" <<'EOF'
import json, sys
nodes = {n["id"]: n for n in json.loads(sys.argv[1])}
n = nodes[int(sys.argv[2])]
assert n["node_name"] == "prysm-test-30", n
assert isinstance(n["serial"], int), n
assert n["pid"] is None or n["pid"] > 0, n
assert (n["width"], n["height"]) in ((640, 400), (None, None)), n
assert set(n) == {"id", "serial", "pid", "binary", "node_name", "width", "height"}, n
EOF
GS=$("$BIN" list)
echo "list (default prefix gamescope): $GS"
[ "$GS" = "[]" ] || fail "default prefix should not match the test source"
echo "ok: list"

# capture_for SECONDS NODE [ARGS...]: runs capture, stops it with SIGINT after SECONDS.
# Sets BYTES, HEADER (first stderr line), STATS (the {"stats":...} line) and RC.
capture_for() {
    local secs=$1 node=$2; shift 2
    set +e
    timeout --preserve-status -s INT "$secs" "$BIN" capture --node "$node" "$@" \
        2>"$WORK/capture.err" | wc -c >"$WORK/capture.bytes"
    RC=${PIPESTATUS[0]}
    set -e
    BYTES=$(tr -d ' ' <"$WORK/capture.bytes")
    HEADER=$(head -n 1 "$WORK/capture.err")
    STATS=$(grep '^{"stats"' "$WORK/capture.err" | tail -n 1 || true)
}

# check_rate NAME MIN_STATIC_REPEATS: header is 640x400 NV12, bytes ≈ 30 fps × 2 s.
check_rate() {
    echo "header: $HEADER"
    echo "stats:  $STATS"
    [ "$RC" -eq 0 ] || { cat "$WORK/capture.err"; fail "$1: capture exited $RC"; }
    python3 - "$HEADER" "$STATS" "$BYTES" "$2" "$1" <<'PY'
import json, sys
header, stats, nbytes = json.loads(sys.argv[1]), json.loads(sys.argv[2])["stats"], int(sys.argv[3])
min_repeats, name = int(sys.argv[4]), sys.argv[5]
assert header["width"] == 640 and header["height"] == 400, header
assert header["format"] == "nv12" and header["stride"] == 640, header
frame = header["frame_bytes"]
assert frame == 640 * 400 * 3 // 2, header
expected = 30 * 2 * frame
print(f"{name}: {nbytes} bytes = {nbytes / frame:.2f} frames, expected {expected} "
      f"(60 frames), ratio {nbytes / expected:.3f}")
assert nbytes % frame == 0, "partial frame on stdout"
assert 0.85 <= nbytes / expected <= 1.05, "frame rate off by more than the tolerance"
assert stats["written"] == nbytes // frame, stats
assert stats["repeated"] >= min_repeats, f"expected at least {min_repeats} repeats: {stats}"
PY
}

echo "== capture: 30 fps source, 2 s"
capture_for 2 "$ID30"
check_rate live 0

echo "== capture: source that almost stops (1 frame/s)"
# The first frame comes at the source's next 1 s tick after connecting (gamescope instead
# paints as soon as a consumer connects), so time 60 frames from the first byte on stdout.
start_source prysm-test-1 1/1
ID1=$(node_id prysm-test-1)
python3 - "$BIN" "$ID1" <<'PY'
import json, subprocess, sys, time
p = subprocess.Popen([sys.argv[1], "capture", "--node", sys.argv[2], "--frames", "60"],
                     stdout=subprocess.PIPE, stderr=subprocess.PIPE)
first, total = None, 0
while chunk := p.stdout.read1(1 << 20):
    first = first or time.monotonic()
    total += len(chunk)
end = time.monotonic()
err = p.stderr.read().decode().splitlines()
assert p.wait() == 0, err
header, stats = json.loads(err[0]), json.loads(err[-1])["stats"]
print("header:", err[0])
print("stats: ", err[-1])
elapsed = end - first
fps = (stats["written"] - 1) / elapsed
print(f"static: {total} bytes = {total / header['frame_bytes']:.2f} frames in {elapsed:.3f} s "
      f"from the first byte: {fps:.1f} fps (target 30), {stats['repeated']} repeats")
assert total == 60 * header["frame_bytes"], total
assert 27 <= fps <= 33, "pacing off by more than 10%"
assert stats["repeated"] >= 55, stats
PY

echo "== capture: --frames, BGRx, --max-height on a non-gamescope node"
"$BIN" capture --node "$ID30" --frames 3 --format bgrx 2>"$WORK/b.err" | wc -c >"$WORK/b.bytes"
head -n 1 "$WORK/b.err"
python3 - "$(head -n 1 "$WORK/b.err")" "$(tr -d ' ' <"$WORK/b.bytes")" <<'PY'
import json, sys
h, n = json.loads(sys.argv[1]), int(sys.argv[2])
# videotestsrc only offers NV12 here, so BGRx falls back to NV12.
assert h["format"] in ("bgrx", "nv12"), h
assert n == 3 * h["frame_bytes"], (n, h)
print(f"--frames 3: {n} bytes, format {h['format']}")
PY
"$BIN" capture --node "$ID30" --frames 3 --max-height 200 2>"$WORK/m.err" >/dev/null
grep -q '"height":400' "$WORK/m.err" || { cat "$WORK/m.err"; fail "--max-height broke negotiation"; }
echo "--max-height 200: producer ignored requested_size, capture kept 640x400"

echo "== capture: stdout closed by the reader"
set +e
"$BIN" capture --node "$ID30" 2>/dev/null | head -c 1000 >/dev/null
RC=${PIPESTATUS[0]}
set -e
echo "exit $RC"
[ "$RC" -eq 0 ] || fail "closed stdout should exit 0, got $RC"

echo "== capture: unknown node"
set +e
"$BIN" capture --node 99999 >/dev/null 2>"$WORK/u.err"
RC=$?
set -e
echo "exit $RC: $(cat "$WORK/u.err")"
[ "$RC" -eq 2 ] || fail "unknown node should exit 2"

echo "== capture: node goes away"
start_source prysm-test-gone 30/1
GONE_PID=${PIDS[-1]}
IDG=$(node_id prysm-test-gone)
"$BIN" capture --node "$IDG" >/dev/null 2>"$WORK/g.err" &
CAP=$!
sleep 1
kill "$GONE_PID"
set +e
wait "$CAP"
RC=$?
set -e
echo "exit $RC: $(grep -v '^{' "$WORK/g.err" | tail -n 1)"
[ "$RC" -eq 3 ] || { cat "$WORK/g.err"; fail "a vanished node should exit 3"; }

echo "ok: all"
