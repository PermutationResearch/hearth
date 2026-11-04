#!/usr/bin/env bash
# The gate for the GitHub Actions runner (docs/plans/github-actions-runner.md):
# crates/hearth-actions and crates/hearth-ci-gate. Each step prints PASS or FAIL;
# the exit status is 1 if any failed.
#
#   scripts/gate-actions.sh            format, clippy, tests, every actions red proof
#   scripts/gate-actions.sh --quick    format, clippy and tests; no red proofs
#
# Cargo runs in the Lima VM through scripts/lima-dev.sh, like other Rust checks
# here. HEARTH_ACTIONS_CARGO names another cargo instead: neither crate has a
# Linux-only dependency.
#
# The red proofs are tests/mutations/actions-*, replayed by
# scripts/regression-mutation-check.sh, which refuses to patch a file with
# uncommitted changes: commit before running the full gate.
set -uo pipefail

root="$(git rev-parse --show-toplevel)"
cd "${root}"
read -r -a cargo <<<"${HEARTH_ACTIONS_CARGO:-bash scripts/lima-dev.sh cargo}"
export HEARTH_ACTIONS_CARGO="${cargo[*]}"

quick=0
case "${1:-}" in
  --quick) quick=1 ;;
  "") ;;
  *) sed -n '2,8p' "$0"; exit 2 ;;
esac

failed=0
step() { # step <name> <command...>
  local name="$1"
  shift
  if "$@"; then
    echo "PASS  ${name}"
  else
    echo "FAIL  ${name}"
    failed=1
  fi
}

step "format" "${cargo[@]}" fmt -p hearth-actions -p hearth-ci-gate --check
step "clippy" "${cargo[@]}" clippy --locked --offline -p hearth-actions -p hearth-ci-gate --all-targets -- -D warnings
step "tests" "${cargo[@]}" test --locked --offline -p hearth-actions -p hearth-ci-gate --no-fail-fast

if ((quick == 0)); then
  names=()
  for dir in tests/mutations/actions-*/; do
    names+=("$(basename "${dir}")")
  done
  step "red proofs (${#names[@]})" bash scripts/regression-mutation-check.sh "${names[@]}"
fi

exit "${failed}"
