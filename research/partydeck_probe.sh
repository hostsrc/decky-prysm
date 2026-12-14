#!/bin/bash
# shellcheck disable=SC2024  # output files are written by the user on purpose (sudo only runs the command)
# PartyDeck capture probe for Prysm (issue #1).
#
# Answers, on a real device, the questions that decide how Prysm can stream
# one view per PartyDeck player:
#   1. Does every player's gamescope publish its own PipeWire video node?
#   2. Can root (Decky's backend runs as root) see and read those nodes?
#   3. Is GStreamer's pipewiresrc available to read them?
#   4. What does kmsgrab capture: which plane/CRTC, what size, what format?
#   5. Does kmsgrab survive a PartyDeck session (optional, --long)?
#
# How to run:
#   1. Start PartyDeck in Game Mode with 2 players and a game running.
#   2. Open a terminal (Desktop Mode Konsole, or SSH as the deck user) and run:
#        bash partydeck_probe.sh            # about 30 seconds
#        bash partydeck_probe.sh --long     # adds a 120 s kmsgrab run
#   3. Share the .tar.gz it prints (it contains process lists, PipeWire node
#      properties and a few screenshots; look through it before posting).
#
# Read-only: it starts no services and changes no settings. It needs sudo
# only for kmsgrab and for the "can root read PipeWire" test.

set -uo pipefail

LONG=0
[ "${1:-}" = "--long" ] && LONG=1

STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="$HOME/prysm-probe-$STAMP"
mkdir -p "$OUT/frames"
REPORT="$OUT/report.txt"
USER_RUNTIME="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"

section() { printf '\n== %s\n' "$1" >> "$REPORT"; }
run() {  # record a command, its output and its exit code
    printf '$ %s\n' "$*" >> "$REPORT"
    "$@" >> "$REPORT" 2>&1
    printf '[exit %s]\n' "$?" >> "$REPORT"
}
have() { command -v "$1" >/dev/null 2>&1; }
can_sudo() { sudo -n true 2>/dev/null; }
render_node_of() {  # /dev/dri/cardN → renderDxxx of the same GPU, or empty
    local node
    for node in /sys/class/drm/"$(basename "$1")"/device/drm/renderD*; do
        if [ -e "$node" ]; then basename "$node"; return; fi
    done
}

echo "Prysm PartyDeck probe → $OUT"
echo "sudo is used for kmsgrab and the root PipeWire test; it may ask for your password."
sudo -v || echo "  (no sudo: root tests will be skipped)"

# ── 1. System ────────────────────────────────────────────────────────────────
section "system"
run grep -E '^(PRETTY_NAME|VERSION_ID|BUILD_ID)=' /etc/os-release
run uname -r
run id
for tool in gamescope partydeck ffmpeg gst-launch-1.0 gst-inspect-1.0 pw-dump; do
    printf '%-16s %s\n' "$tool" "$(command -v "$tool" || echo MISSING)" >> "$REPORT"
done
have gamescope && run gamescope --version
have ffmpeg && run ffmpeg -hide_banner -version
if have ffmpeg; then
    printf '$ ffmpeg -encoders | grep vaapi\n' >> "$REPORT"
    ffmpeg -hide_banner -encoders 2>/dev/null | grep -i vaapi >> "$REPORT"
fi
section "gstreamer pipewiresrc"
if have gst-inspect-1.0; then
    run gst-inspect-1.0 pipewiresrc
else
    echo "gst-inspect-1.0 not installed" >> "$REPORT"
fi

# ── 2. Processes ─────────────────────────────────────────────────────────────
section "processes (gamescope, partydeck, kwin)"
ps -eo pid,ppid,user,etimes,args --forest \
    | grep -E 'gamescope|partydeck|kwin_wayland|PID' | grep -v grep >> "$REPORT"

# ── 3. DRM devices ───────────────────────────────────────────────────────────
section "drm devices"
for card in /sys/class/drm/card[0-9]*; do
    name="$(basename "$card")"
    case "$name" in
        *-*)
            printf '%-28s status=%s enabled=%s\n' "$name" \
                "$(cat "$card/status" 2>/dev/null)" "$(cat "$card/enabled" 2>/dev/null)" >> "$REPORT"
            ;;
        *)
            printf '%-28s driver=%s render=%s\n' "$name" \
                "$(basename "$(readlink -f "$card/device/driver")")" \
                "$(render_node_of "$name")" >> "$REPORT"
            ;;
    esac
done

# ── 4. PipeWire video nodes ──────────────────────────────────────────────────
summarize_nodes() {  # stdin: pw-dump JSON → one line per video node
    python3 -c '
import json, sys
try:
    objs = json.load(sys.stdin)
except Exception as e:
    print(f"pw-dump output not parseable: {e}")
    sys.exit(0)

def props(o):
    return ((o.get("info") or {}).get("props")) or {}

nodes = [o for o in objs if o.get("type") == "PipeWire:Interface:Node"
         and str(props(o).get("media.class", "")).startswith("Video/")]
print(f"{len(nodes)} video node(s)")
for o in nodes:
    p = props(o)
    fmt = ""
    for param in ((o.get("info") or {}).get("params") or {}).get("EnumFormat") or []:
        size = param.get("size")
        if isinstance(size, dict):
            size = size.get("default", size)
        fmt = " format={} size={}".format(param.get("format"), size)
        break
    print("id={} serial={} name={!r} class={} pid={} binary={}{}".format(
        o.get("id"), p.get("object.serial"), p.get("node.name"), p.get("media.class"),
        p.get("application.process.id"), p.get("application.process.binary"), fmt))
'
}

video_source_ids() {  # $1: pw-dump JSON file → ids of Video/Source nodes
    python3 -c '
import json, sys
for o in json.load(open(sys.argv[1])):
    p = ((o.get("info") or {}).get("props")) or {}
    if o.get("type") == "PipeWire:Interface:Node" and str(p.get("media.class", "")).startswith("Video/Source"):
        print(o["id"])
' "$1"
}

section "pipewire video nodes as $(id -un)"
if have pw-dump; then
    pw-dump > "$OUT/pw-dump-user.json" 2>> "$REPORT"
    summarize_nodes < "$OUT/pw-dump-user.json" >> "$REPORT"
else
    echo "pw-dump not installed" >> "$REPORT"
fi

section "pipewire video nodes as root (XDG_RUNTIME_DIR=$USER_RUNTIME)"
if have pw-dump && can_sudo; then
    sudo env XDG_RUNTIME_DIR="$USER_RUNTIME" pw-dump > "$OUT/pw-dump-root.json" 2>> "$REPORT"
    summarize_nodes < "$OUT/pw-dump-root.json" >> "$REPORT"
else
    echo "skipped (no pw-dump or no sudo)" >> "$REPORT"
fi

# ── 5. Grab one frame from each video source node ───────────────────────────
section "pipewiresrc frame grabs"
if have gst-launch-1.0 && gst-inspect-1.0 pipewiresrc >/dev/null 2>&1 && [ -s "$OUT/pw-dump-user.json" ]; then
    for id in $(video_source_ids "$OUT/pw-dump-user.json"); do
        for who in user root; do
            png="$OUT/frames/pw-node$id-$who.png"
            cmd=(timeout 10 gst-launch-1.0 -q pipewiresrc path="$id" num-buffers=1
                 ! videoconvert ! pngenc ! filesink location="$png")
            if [ "$who" = root ]; then
                can_sudo || continue
                cmd=(sudo env XDG_RUNTIME_DIR="$USER_RUNTIME" "${cmd[@]}")
            fi
            "${cmd[@]}" >> "$REPORT" 2>&1
            rc=$?
            if [ -s "$png" ]; then result="frame saved $(basename "$png")"; else result="no frame"; fi
            printf 'node %s as %s: exit %s, %s\n' "$id" "$who" "$rc" "$result" >> "$REPORT"
        done
    done
else
    echo "skipped (no gst-launch-1.0 / pipewiresrc, or no pw-dump)" >> "$REPORT"
fi

# ── 6. kmsgrab: which plane, which size and format ──────────────────────────
section "kmsgrab"
if have ffmpeg && can_sudo; then
    for card in /dev/dri/card[0-9]*; do
        render="$(render_node_of "$card")"
        if [ -z "$render" ]; then
            echo "$card: no render node, skipped" >> "$REPORT"
            continue
        fi
        log="$OUT/kmsgrab-$(basename "$card").log"
        sudo ffmpeg -hide_banner -loglevel debug -nostdin -device "$card" -f kmsgrab -i - \
            -frames:v 1 -vaapi_device "/dev/dri/$render" \
            -vf "hwmap=derive_device=vaapi,scale_vaapi=format=nv12,hwdownload,format=nv12" \
            -y "$OUT/frames/kmsgrab-$(basename "$card").png" > "$log" 2>&1
        printf '%s (render %s): exit %s\n' "$card" "$render" "$?" >> "$REPORT"
        grep -E 'Plane [0-9]+: CRTC|framebuffer|Template|No usable planes|format changed|[Ee]rror' "$log" \
            | head -40 >> "$REPORT"
    done
else
    echo "skipped (no ffmpeg or no sudo)" >> "$REPORT"
fi

# ── 7. Optional: kmsgrab stability over 120 s ────────────────────────────────
if [ "$LONG" = 1 ]; then
    section "kmsgrab 120 s stability run"
    card=""
    render=""
    for c in /dev/dri/card[0-9]*; do
        r="$(render_node_of "$c")"
        if [ -n "$r" ]; then card="$c"; render="$r"; break; fi
    done
    if [ -n "$card" ] && have ffmpeg && can_sudo; then
        echo "Running kmsgrab for 120 s on $card; keep playing..."
        sudo timeout 130 ffmpeg -hide_banner -loglevel warning -nostdin -device "$card" -framerate 30 \
            -f kmsgrab -i - -t 120 -vaapi_device "/dev/dri/$render" \
            -vf "hwmap=derive_device=vaapi,scale_vaapi=w=-2:h=min(ih\,720):format=nv12" \
            -c:v h264_vaapi -b:v 5000k -f null - > "$OUT/kmsgrab-long.log" 2>&1
        printf '%s: exit %s after the 120 s run\n' "$card" "$?" >> "$REPORT"
        printf 'format changes: %s\n' "$(grep -c 'format changed' "$OUT/kmsgrab-long.log")" >> "$REPORT"
        tail -20 "$OUT/kmsgrab-long.log" >> "$REPORT"
    else
        echo "skipped (no usable card, no ffmpeg or no sudo)" >> "$REPORT"
    fi
fi

# Frames written by root → owned by the user before packing.
sudo -n chown -R "$(id -u):$(id -g)" "$OUT" 2>/dev/null || true
tar -czf "$OUT.tar.gz" -C "$(dirname "$OUT")" "$(basename "$OUT")"
echo
echo "Done. Report: $REPORT"
echo "Archive to share: $OUT.tar.gz"
