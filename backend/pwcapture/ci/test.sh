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
