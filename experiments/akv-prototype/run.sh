#!/usr/bin/env bash
# One entry point for the isolated prototype; never starts a model server.
set -euo pipefail
prototype_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
export CARGO_TARGET_DIR="${HEARTH_AKV_TARGET_DIR:-$prototype_dir/driver/target}"
export CARGO_INCREMENTAL=0
cargo build --manifest-path "$prototype_dir/driver/Cargo.toml" --locked -j 1
driver="$CARGO_TARGET_DIR/debug/hearth-akv-prototype-driver"
if [[ "${1:-}" == test ]]; then
  cd "$prototype_dir"
  HEARTH_AKV_DRIVER="$driver" python3 -m unittest -v test_benchmark
else
  exec python3 "$prototype_dir/benchmark.py" "$@" --driver "$driver"
fi
