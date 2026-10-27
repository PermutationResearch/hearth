#!/usr/bin/env bash
set -euo pipefail
experiment_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
export CARGO_TARGET_DIR="${HEARTH_MEMORY_TARGET_DIR:-${TMPDIR:-/tmp}/hearth-memory-benchmark-target}"
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
cargo build --manifest-path "$experiment_dir/driver/Cargo.toml" --locked --offline -j 1
export HEARTH_MEMORY_DRIVER="$CARGO_TARGET_DIR/debug/hearth-memory-benchmark-driver"
if [[ "${1:-}" == test ]]; then
  cd "$experiment_dir"
  python3 -m unittest discover -v -p 'test_*.py'
elif [[ "${1:-}" == run ]]; then
  exec python3 "$experiment_dir/benchmark.py" "$@" --driver "$HEARTH_MEMORY_DRIVER"
else
  exec python3 "$experiment_dir/benchmark.py" "$@"
fi
