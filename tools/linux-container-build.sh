#!/usr/bin/env bash
set -euo pipefail
export PATH="/cargo/bin:$PATH"
export CARGO_HOME=/cargo RUSTUP_HOME=/rustup CARGO_TARGET_DIR=/build
export STEAM_SDK_LOCATION=/steam-sdk
export CHEMGAME_DATA_ROOT=/release/test-data
operation=$1
rust_version=$2
if [[ $operation == setup ]]; then
    for program in cc c++ cmake pkg-config readelf ldd; do command -v "$program"; done
    pkg-config --exists alsa libudev x11 xkbcommon wayland-client
    if [[ ! -x /cargo/bin/rustup ]]; then
        curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error https://sh.rustup.rs -o /tmp/chemgame-rustup.sh
        sh /tmp/chemgame-rustup.sh -y --profile minimal --default-toolchain "$rust_version" --no-modify-path
    fi
    if ! rustup run "$rust_version" rustc --version >/dev/null 2>&1; then
        rustup toolchain install "$rust_version" --profile minimal --component rustfmt,clippy
    fi
    rustup default "$rust_version"
    rustc --version
    exit
fi
if [[ $operation == test ]]; then
    cd /release/source
    cargo test --workspace --locked
    exit
fi
# The host sends the key over an anonymous pipe. Podman never receives it as a
# container env option (which would persist it in container metadata).
IFS= read -r CHEMGAME_ASSET_KEY
export CHEMGAME_ASSET_KEY
[[ $CHEMGAME_ASSET_KEY =~ ^[0-9a-fA-F]{64}$ ]] || { echo 'Missing release asset key' >&2; exit 1; }
cd /release/source
python3 tools/release_support.py verify-snapshot /release/source
python3 tools/release_support.py verify-audio /release/source
if [[ ${3:-false} != true ]]; then
    cargo test --workspace --locked
fi
cargo build --locked --release --bin chemgame --bin pack-assets --features packed-assets
if [[ ! -d /release/packs ]]; then
    /build/release/pack-assets --output /release/packs
else
    /build/release/pack-assets --output /release/packs --verify-only
fi
readelf -d /build/release/chemgame > /release/linux-dynamic.txt
grep -E '(RPATH|RUNPATH).*\$ORIGIN' /release/linux-dynamic.txt
ldd /build/release/chemgame > /release/linux-dependencies.txt
cat /release/linux-dependencies.txt
if grep -q 'not found' /release/linux-dependencies.txt; then exit 1; fi
args=()
if [[ ${3:-false} == true ]]; then args+=(--skip-tests); fi
python3 tools/release_support.py stage /release/source /release/packs /build/release Linux /release/linux-content "${args[@]}"
