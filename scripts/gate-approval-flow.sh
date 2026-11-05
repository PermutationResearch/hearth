#!/usr/bin/env bash
# The gate for the approval-flow model (docs/formal/ApprovalFlow.tla). Each step
# prints PASS or FAIL; the exit status is 1 if any step failed.
#
#   scripts/gate-approval-flow.sh           the model, its known gap, every red proof
#   scripts/gate-approval-flow.sh --quick   the model and its known gap
#
# TLC proves properties of the model, not of the Rust: docs/formal/README.md says
# what connects them. The red proofs are tests/mutations/approval-flow-*, replayed
# by scripts/regression-mutation-check.sh, which refuses to patch a file with
# uncommitted changes: commit before running the full gate.
set -uo pipefail

root="$(git rev-parse --show-toplevel)"
cd "${root}"

quick=0
case "${1:-}" in
  --quick) quick=1 ;;
  "") ;;
  *) sed -n '2,6p' "$0"; exit 2 ;;
esac

spec=docs/formal/ApprovalFlow.tla
failed=0

# The model holds every property in its configuration.
if bash scripts/tlc.sh "${spec}" docs/formal/ApprovalFlow.cfg; then
  echo "PASS  model: every invariant holds"
else
  echo "FAIL  model: every invariant holds"
  failed=1
fi

# The known gap still shows. Exit 1 with this invariant named is the only pass:
# once it stops failing, the fix belongs in ApprovalFlow.cfg and this step goes.
gap="$(bash scripts/tlc.sh "${spec}" docs/formal/ApprovalFlow_orphan.cfg)"
gap_status=$?
printf '%s\n' "${gap}"
if ((gap_status == 1)) && grep -q 'Invariant NoRunningCallAfterTurnEnds is violated' <<<"${gap}"; then
  echo "PASS  known gap: a call can stay running after its turn ends"
else
  echo "FAIL  known gap: expected NoRunningCallAfterTurnEnds to be violated (tlc exit ${gap_status})"
  failed=1
fi

if ((quick == 0)); then
  # A list, not an array: macOS's bash 3.2 has no mapfile.
  proofs="$(bash scripts/regression-mutation-check.sh --list | grep '^approval-flow-')"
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
