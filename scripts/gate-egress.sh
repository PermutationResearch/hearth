#!/usr/bin/env bash
# The gate for crates/hearth-egress (docs/plans/guest-egress.md): what must hold
# before an egress PR is reviewed. Each step prints PASS or FAIL; the exit status
# is the number of failed steps, capped at 1.
#
#   scripts/gate-egress.sh            format, clippy, every test, every egress red proof
#   scripts/gate-egress.sh --quick    format, clippy and tests; no red proofs
#
# Cargo runs in the Lima VM through scripts/lima-dev.sh, like every other Rust
# check here. HEARTH_EGRESS_CARGO names another cargo instead: hearth-egress has
# no Linux-only dependency, so a plain cargo on any host builds it. Its tests
# that bind a loopback socket are #[ignore]d for sandboxes that refuse bind;
# this gate runs them.
#
# The red proofs are tests/mutations/egress-*, replayed by
# scripts/regression-mutation-check.sh, which refuses to patch a file with
# uncommitted changes: commit before running the full gate.
set -uo pipefail

root="$(git rev-parse --show-toplevel)"
cd "${root}"
read -r -a cargo <<<"${HEARTH_EGRESS_CARGO:-bash scripts/lima-dev.sh cargo}"
export HEARTH_EGRESS_CARGO="${cargo[*]}"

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

step "format" "${cargo[@]}" fmt -p hearth-egress --check
step "clippy" "${cargo[@]}" clippy --locked --offline -p hearth-egress --all-targets -- -D warnings
step "tests" "${cargo[@]}" test --locked --offline -p hearth-egress -- --include-ignored

if ((quick == 0)); then
  proofs=()
  while IFS= read -r name; do proofs+=("${name}"); done < <(
    bash scripts/regression-mutation-check.sh --list | grep '^egress-'
  )
  if ((${#proofs[@]} == 0)); then
    echo "FAIL  red proofs: none found under tests/mutations/egress-*"
    failed=1
  else
    step "red proofs (${#proofs[@]})" bash scripts/regression-mutation-check.sh "${proofs[@]}"
  fi
fi

exit "${failed}"
