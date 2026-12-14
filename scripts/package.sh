#!/bin/bash
# Build the installable plugin zip. This is the only place that knows which
# files ship and where they go; `make dist`, `make deploy` and both GitHub
# workflows call it.
#
#   scripts/package.sh <zip-path> [mediamtx-binary] [prysm-engine-binary] [prysm-pwcapture-binary]
#
# Run `pnpm build` first (it writes dist/index.js). Without a MediaMTX binary
# the zip still works, but only for the MPEG-TS method; without prysm-engine
# the "Rust (experimental)" WebRTC engine is unavailable; without
# prysm-pwcapture, per-player (PartyDeck) streams are unavailable.
set -euo pipefail

ZIP="${1:?usage: $0 <zip-path> [mediamtx-binary] [prysm-engine-binary] [prysm-pwcapture-binary]}"
MEDIAMTX="${2:-}"
ENGINE="${3:-}"
PWCAPTURE="${4:-}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ZIP_ABS="$(cd "$(dirname "$ZIP")" && pwd)/$(basename "$ZIP")"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
P="$STAGE/Prysm"

[ -f "$ROOT/dist/index.js" ] || { echo "dist/index.js missing: run pnpm build first" >&2; exit 1; }

mkdir -p "$P/dist" "$P/server" "$P/bin" "$P/py_modules"
cp "$ROOT"/{plugin.json,package.json,main.py,LICENSE,README.md} "$P/"   # Decky plugin root
cp "$ROOT/dist/index.js" "$P/dist/"                                    # QAM panel
cp -R "$ROOT/py_modules/prysm" "$P/py_modules/"                        # backend logic
cp "$ROOT"/server/{stream_server.py,viewer.html,mpegts_viewer.html} "$P/server/"
mkdir -p "$P/server/vendor"
cp "$ROOT"/server/vendor/{mpegts.js,mpegts.js.LICENSE} "$P/server/vendor/"
cp "$ROOT/bin/mediamtx.yml" "$P/bin/"
find "$P" -name __pycache__ -prune -exec rm -rf {} +

if [ -n "$MEDIAMTX" ]; then
    install -m 755 "$MEDIAMTX" "$P/bin/mediamtx"
else
    echo "warning: no MediaMTX binary given; the WebRTC method will not work" >&2
fi
if [ -n "$ENGINE" ]; then
    install -m 755 "$ENGINE" "$P/bin/prysm-engine"
else
    echo "warning: no prysm-engine binary given; the Rust WebRTC engine will not work" >&2
fi
if [ -n "$PWCAPTURE" ]; then
    install -m 755 "$PWCAPTURE" "$P/bin/prysm-pwcapture"
else
    echo "warning: no prysm-pwcapture binary given; per-player streams will not work" >&2
fi

rm -f "$ZIP_ABS"
(cd "$STAGE" && zip -qr "$ZIP_ABS" Prysm)
echo "Created $ZIP ($(du -h "$ZIP_ABS" | cut -f1))"
