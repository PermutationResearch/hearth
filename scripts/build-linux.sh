#!/usr/bin/env bash
# Build a static Linux hearth-host from any machine with rustup, no cross
# toolchain needed (musl CRT ships with the target; rust-lld links).
#   scripts/build-linux.sh [aarch64|x86_64]
set -euo pipefail
arch="${1:-aarch64}"
target="$arch-unknown-linux-musl"
rustup target add "$target" >/dev/null
cargo build --release -j 2 --target "$target" -p hearth-host
echo "${CARGO_TARGET_DIR:-target}/$target/release/hearth-host"
