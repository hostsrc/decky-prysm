# Build and test image for prysm-pwcapture.
#
# Ubuntu 24.04: the oldest LTS the pipewire crate 0.10 builds against. On 22.04 (libpipewire
# 0.3.48 headers) libspa 0.10.1 fails to compile: spa_video_info_raw has no `flags` field and
# `modifier` is i64 there, and spa_meta_first / spa_meta_region_is_valid are missing. The
# binary only needs GLIBC_2.34 symbols and libpipewire-0.3.so.0 (check.sh prints both).
#
# ffmpeg (libx264) and procps are for the engine's per-player test, backend/engine/ci/players.sh.
#
# Also used by CI (.github/workflows/build.yml, job "pwcapture"). Usage, from the repo root:
#   docker build -t prysm-pwcapture-ci backend/pwcapture/ci
#   docker run --rm -v "$PWD:/src" prysm-pwcapture-ci backend/pwcapture/ci/check.sh
#   docker run --rm -v "$PWD:/src" -w /src prysm-pwcapture-ci backend/engine/ci/players.sh
FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update -q \
 && apt-get install -y -q --no-install-recommends \
      ca-certificates curl build-essential pkg-config clang libclang-dev \
      libpipewire-0.3-dev pipewire pipewire-bin wireplumber dbus \
      gstreamer1.0-tools gstreamer1.0-pipewire \
      gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
      python3 file procps ffmpeg \
 && rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable \
      --component rustfmt,clippy \
 && chmod -R a+w "$RUSTUP_HOME" "$CARGO_HOME" \
 && rustc --version && pkg-config --modversion libpipewire-0.3

WORKDIR /src
