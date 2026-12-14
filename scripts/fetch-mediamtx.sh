#!/bin/bash
# Download the MediaMTX binary that the WebRTC method runs, and check it
# against a hash pinned here (not one fetched from the same release).
#
#   scripts/fetch-mediamtx.sh <output-path>
#
# To upgrade: change VERSION and SHA256 together (the .sha256sum file next
# to the archive on the release page has the new hash).
set -euo pipefail

VERSION="1.11.3"
SHA256="b2e65c0be00434b13e01feb64e85af4bc65fa3c62d1b9aa2d4139bd28d795cba"  # linux_amd64 archive
URL="https://github.com/bluenviron/mediamtx/releases/download/v${VERSION}/mediamtx_v${VERSION}_linux_amd64.tar.gz"

OUT="${1:?usage: $0 <output-path>}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

curl -fsSL "$URL" -o "$TMP/mediamtx.tar.gz"
echo "$SHA256  $TMP/mediamtx.tar.gz" | (sha256sum -c - 2>/dev/null || shasum -a 256 -c -) >/dev/null \
    || { echo "MediaMTX checksum mismatch for $URL" >&2; exit 1; }
tar -xzf "$TMP/mediamtx.tar.gz" -C "$TMP" mediamtx
mkdir -p "$(dirname "$OUT")"
install -m 755 "$TMP/mediamtx" "$OUT"
echo "MediaMTX v$VERSION → $OUT"
