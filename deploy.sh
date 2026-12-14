#!/bin/bash
# Build and install Prysm on a device over SSH (same as `make deploy`).
#
#   ./deploy.sh 192.168.1.50
#   DECK_USER=bazzite ./deploy.sh steamdeck.local
set -euo pipefail

DECK_HOST="${1:-${DECK_HOST:-}}"
if [ -z "$DECK_HOST" ]; then
    echo "usage: ./deploy.sh <device-ip-or-host>"
    exit 1
fi
exec make -C "$(dirname "$0")" deploy DECK_IP="$DECK_HOST" DECK_USER="${DECK_USER:-deck}"
