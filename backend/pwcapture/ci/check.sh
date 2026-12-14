#!/usr/bin/env bash
# Everything CI runs for prysm-pwcapture, inside the ci/Dockerfile image:
# fmt, clippy, unit tests, release build, its dynamic dependencies, then test.sh.
#
#   docker build -t prysm-pwcapture-ci backend/pwcapture/ci
#   docker run --rm -v "$PWD:/src" prysm-pwcapture-ci backend/pwcapture/ci/check.sh
set -euo pipefail
cd "$(dirname "$0")/../.."   # backend/

TARGET=${CARGO_TARGET_DIR:-$PWD/target}
BIN=$TARGET/release/prysm-pwcapture

echo "== toolchain"
rustc --version
echo "libpipewire-0.3 headers: $(pkg-config --modversion libpipewire-0.3)"
ldd --version | sed -n 1p   # sed reads everything: no SIGPIPE under pipefail

echo "== fmt";    cargo fmt --all -- --check
echo "== clippy"; cargo clippy -p prysm-pwcapture --all-targets -- -D warnings
echo "== test";   cargo test -p prysm-pwcapture
echo "== build";  cargo build --release -p prysm-pwcapture

echo "== binary"
file "$BIN"
ls -l "$BIN" | awk '{printf "prysm-pwcapture: %.2f MB\n", $5/1048576}'
ldd "$BIN"
echo "highest glibc symbol version needed: $(objdump -T "$BIN" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -n 1)"

echo "== integration"
pwcapture/ci/test.sh "$BIN"
