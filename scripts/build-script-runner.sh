#!/usr/bin/env bash
# Build a Linux runner package directory without installing or deploying it.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <aarch64|x86_64> <output-directory>" >&2
  exit 2
fi
case "$1" in
  aarch64|x86_64) target="$1-unknown-linux-musl" ;;
  *) echo "unsupported architecture: $1" >&2; exit 2 ;;
esac
output="$2"
case "$output" in /*) ;; *) output="$PWD/$output" ;; esac
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
case "$target_dir" in /*) ;; *) target_dir="$root/$target_dir" ;; esac
cargo build --locked --release --target "$target" -p hearth-script-experiment --bin hearth-script-experiment
mkdir -p "$output/bin"
install -m 0555 "$target_dir/$target/release/hearth-script-experiment" "$output/bin/hearth-script"
printf '%s\n' "$output/bin/hearth-script"
