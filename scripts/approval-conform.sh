#!/usr/bin/env bash
# Check a recorded journal against the approval-flow model, one model reply at a
# time (docs/formal/TraceApprovalFlow.tla). Prints PASS or FAIL per reply; exits 0
# only when every reply is a behaviour the model allows.
#
#   scripts/approval-conform.sh JOURNAL [--max-unseen K]
#
# JOURNAL is what scripts/approval_trace.py reads. A reply is accepted when TLC
# finds a behaviour that matches all its lines, which TLC reports as a violation
# of TraceNotDone. A reply no behaviour matches is rejected, with the most lines
# any behaviour matched. Exit 1 when a reply is rejected or an event is not for
# the call proposed, 2 when the journal is refused (outside the model), 3 when
# TLC could not give an answer.
set -uo pipefail

journal="${1:-}"
[[ -n "${journal}" && -f "${journal}" ]] || { sed -n '2,13p' "$0"; exit 2; }
# Absolute, since the rest runs from the repository root.
journal="$(cd "$(dirname "${journal}")" && pwd)/$(basename "${journal}")"
shift

cd "$(dirname "$0")/.." || exit 3
max_unseen=1
case "${1:-}" in
  --max-unseen) max_unseen="${2:?--max-unseen needs a number}" ;;
  "") ;;
  *) sed -n '2,13p' "$0"; exit 2 ;;
esac

work="$(mktemp -d "${TMPDIR:-/tmp}/approval-conform.XXXXXX")" || exit 3
trap 'rm -rf "${work}"' EXIT

python3 scripts/approval_trace.py "${journal}" "${work}" --max-unseen "${max_unseen}" >"${work}/replies"
converted=$?
if ((converted == 1)); then
  echo "FAIL  journal: an event is not for the call that was proposed (above)"
  exit 1
elif ((converted != 0)); then
  exit "${converted}"
fi

rejected=0
broken=0
while IFS= read -r dir; do
  name="$(basename "${dir}")"
  cp docs/formal/ApprovalFlow.tla docs/formal/TraceApprovalFlow.tla "${dir}/"
  lines="$(grep -c '|-> "' "${dir}/ApprovalTraceData.tla")"
  TLA_WORKERS=1 bash scripts/tlc.sh "${dir}/TraceApprovalFlow.tla" "${dir}/run.cfg" >"${dir}/tlc.log" 2>&1
  status=$?
  furthest="$(grep -oE '<<"matched", [0-9]+>>' "${dir}/tlc.log" | grep -oE '[0-9]+' | sort -n | tail -1)"
  if ((status == 1)) && grep -q 'Invariant TraceNotDone is violated' "${dir}/tlc.log"; then
    echo "PASS  ${name}: all ${lines} lines are a behaviour of the model"
  elif ((status == 0)); then
    matched="${furthest:-0}"
    echo "FAIL  ${name}: no behaviour matches; at most ${matched} of ${lines} lines matched, line $((matched + 1)) is:"
    sed -n '/^Trace == <</,/>>$/p' "${dir}/ApprovalTraceData.tla" | sed -n "$((matched + 2))p" | sed 's/^ */      /'
    rejected=1
  else
    echo "ERROR ${name}: TLC gave no answer (exit ${status}); its output:"
    tail -20 "${dir}/tlc.log" | sed 's/^/      /'
    broken=1
  fi
done <"${work}/replies"

((broken)) && exit 3
exit "${rejected}"
