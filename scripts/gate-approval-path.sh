#!/usr/bin/env bash
# The gate for the approval path (crates/hearth-approval). Each step prints
# PASS or FAIL; the exit status is 1 if any step failed.
#
#   scripts/gate-approval-path.sh                  the proofs, the crate's tests, every red proof
#   scripts/gate-approval-path.sh --quick          the proofs
#   scripts/gate-approval-path.sh --harness NAME   one proof (what a red proof's check runs)
#
# The proofs are Kani's (https://model-checking.github.io/kani/). Install it
# once: `cargo install --locked kani-verifier && cargo kani setup`. They are
# proofs of crates/hearth-approval, which does no I/O: docs/verification/
# approval-path.md says what connects them to the control plane. The crate has
# no dependencies, so this runs wherever Kani does, with no VM. The red proofs
# are tests/mutations/approval-path-*, replayed by
# scripts/regression-mutation-check.sh, which refuses to patch a file with
# uncommitted changes: commit before running the full gate.
set -uo pipefail

root="$(git rev-parse --show-toplevel)"
cd "${root}"

# Plain rustc, whatever compiler wrappers this machine's cargo configures.
export RUSTC_WRAPPER="" RUSTC_WORKSPACE_WRAPPER=""

if ! cargo kani --version >/dev/null 2>&1; then
  echo "FAIL  Kani is not installed: cargo install --locked kani-verifier && cargo kani setup"
  exit 1
fi

# Run Kani and require that it verified exactly `$1` harnesses and failed none.
# Kani's summary line is the evidence: a run that verified nothing has none.
verified() {
  local want="$1" out
  shift
  out="$(cargo kani -p hearth-approval "$@" 2>&1)"
  printf '%s\n' "${out}"
  grep -Eq "^Complete - ${want} successfully verified harnesses, 0 failures, ${want} total\.$" <<<"${out}"
}

case "${1:-}" in
  --harness)
    [[ -n "${2:-}" ]] || { sed -n '2,8p' "$0"; exit 2; }
    verified 1 --harness "$2"
    exit $?
    ;;
  --quick | "") ;;
  *) sed -n '2,8p' "$0"; exit 2 ;;
esac

failed=0

# Every harness in the crate: counted from the source, so one that stops being
# built is a failure, not a smaller total.
harnesses="$(grep -c '#\[kani::proof\]' crates/hearth-approval/src/proofs.rs)"
if verified "${harnesses}" >/dev/null; then
  echo "PASS  proofs: ${harnesses} harnesses verified"
else
  echo "FAIL  proofs: not all ${harnesses} harnesses verified (cargo kani -p hearth-approval)"
  failed=1
fi

if [[ "${1:-}" != --quick ]]; then
  # The same promises, by property test, on the build people run.
  if cargo test -p hearth-approval >/dev/null 2>&1; then
    echo "PASS  tests: cargo test -p hearth-approval"
  else
    echo "FAIL  tests: cargo test -p hearth-approval"
    failed=1
  fi

  # A list, not an array: macOS's bash 3.2 has no mapfile.
  proofs="$(bash scripts/regression-mutation-check.sh --list | grep '^approval-path-')"
  # shellcheck disable=SC2086 # ${proofs} splits on purpose: one name per argument
  if [[ -z "${proofs}" ]]; then
    echo "FAIL  red proofs: none found"
    failed=1
  elif bash scripts/regression-mutation-check.sh ${proofs}; then
    echo "PASS  red proofs: $(wc -l <<<"${proofs}" | tr -d ' ') defects caught"
  else
    echo "FAIL  red proofs"
    failed=1
  fi
fi

exit "${failed}"
