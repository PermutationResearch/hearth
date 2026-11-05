#!/usr/bin/env bash
# Focused gate for the experimental script engine; not a Hearth release gate.
set -euo pipefail
cd "$(dirname "$0")"
export PYTHONDONTWRITEBYTECODE=1
python3 engineering_policy.py --base "${HEARTH_SCRIPT_POLICY_BASE:-HEAD}"
python3 -m unittest discover -s tests -p test_engineering_policy.py
python3 -m unittest discover -s tests -p test_main_push_gate.py
python3 -m unittest discover -s ../../crates/hearth-host/tests -p test_real_zfs_snapshot_probe.py
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
