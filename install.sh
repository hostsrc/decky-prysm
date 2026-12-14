#!/bin/bash
# Prysm installer for Steam Deck, Steam Machine, Bazzite and other gamescope-session systems
# with Decky Loader. Run it in a terminal (Desktop Mode → Konsole, or SSH).
#
# Usage:
#   curl -sL https://raw.githubusercontent.com/hostsrc/decky-prysm/main/install.sh | bash
#   PRYSM_ZIP=./Prysm-v0.3.1.zip ./install.sh    # install a zip you already have
#
# It downloads the latest release zip from GitHub (the repo itself has no
# built frontend), unpacks it into ~/homebrew/plugins/Prysm and restarts Decky.

set -euo pipefail

PLUGIN_NAME="Prysm"
PLUGINS_DIR="$HOME/homebrew/plugins"
PLUGIN_DIR="$PLUGINS_DIR/$PLUGIN_NAME"
RELEASE_API="https://api.github.com/repos/hostsrc/decky-prysm/releases/latest"
TMP_DIR="$(mktemp -d /tmp/prysm-install.XXXXXX)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo ""
echo "  ▲ PRYSM — Split your screen everywhere"
echo "  ─────────────────────────────────────────"
echo ""

if [ ! -d "$PLUGINS_DIR" ]; then
    echo "  ✗ Decky Loader not found at $PLUGINS_DIR"
    echo "    Install Decky first: https://decky.xyz"
    exit 1
fi
echo "  ✓ Decky Loader found"

for tool in curl unzip python3; do
    if ! command -v "$tool" &>/dev/null; then
        echo "  ✗ $tool is required but not installed"
        exit 1
    fi
done

if [ -n "${PRYSM_ZIP:-}" ]; then
    cp "$PRYSM_ZIP" "$TMP_DIR/prysm.zip"
    echo "  ✓ Using $PRYSM_ZIP"
else
    echo "  → Looking up the latest release..."
    ZIP_URL="$(curl -fsSL "$RELEASE_API" | python3 -c '
import json, sys
assets = json.load(sys.stdin).get("assets", [])
urls = [a["browser_download_url"] for a in assets if a["name"].endswith(".zip")]
print(urls[0] if urls else "")
')"
    if [ -z "$ZIP_URL" ]; then
        echo "  ✗ No release zip found at $RELEASE_API"
        exit 1
    fi
    curl -fsSL "$ZIP_URL" -o "$TMP_DIR/prysm.zip"
    echo "  ✓ Downloaded $(basename "$ZIP_URL")"
fi

unzip -q "$TMP_DIR/prysm.zip" -d "$TMP_DIR/unpacked"
if [ ! -f "$TMP_DIR/unpacked/$PLUGIN_NAME/main.py" ]; then
    echo "  ✗ The zip does not contain $PLUGIN_NAME/main.py"
    exit 1
fi

# Decky owns the plugins folder as root, so writing into it needs sudo.
echo "  → Installing to $PLUGIN_DIR (sudo may ask for your password)"
sudo rm -rf "$PLUGIN_DIR"
sudo cp -r "$TMP_DIR/unpacked/$PLUGIN_NAME" "$PLUGIN_DIR"
if [ -f "$PLUGIN_DIR/bin/mediamtx" ]; then
    sudo chmod +x "$PLUGIN_DIR/bin/mediamtx"
fi
echo "  ✓ Plugin files installed"

if command -v ffmpeg &>/dev/null; then
    echo "  ✓ ffmpeg found"
else
    echo "  ⚠ ffmpeg not found — Prysm needs it to capture the screen"
fi

echo "  → Restarting Decky Loader..."
if sudo systemctl restart plugin_loader 2>/dev/null; then
    echo "  ✓ Decky Loader restarted"
else
    echo "  ⚠ Could not restart Decky Loader (try: sudo systemctl restart plugin_loader)"
fi

echo ""
echo "  ✓ Prysm installed!"
echo ""
echo "  Switch to Game Mode → press ... (QAM) → find Prysm"
echo ""
