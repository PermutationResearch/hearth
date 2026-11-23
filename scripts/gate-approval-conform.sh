#!/usr/bin/env bash
# The gate for checking journals against the approval-flow model
# (docs/plans/approval-log-conformance.md). Each step prints PASS or FAIL; the exit
# status is 1 if any step failed.
#
#   scripts/gate-approval-conform.sh           converter tests, every known journal, every red proof
#   scripts/gate-approval-conform.sh --quick   converter tests, every known journal
#
# docs/formal/traces/expected.tsv gives each known journal's answer: pass, or fail at
# a reply and line, or fail before TLC. A bad journal that fails somewhere else is a
# FAIL here, so a checker broken in a new way cannot pass by luck. The red proofs are
# tests/mutations/approval-conform-*, replayed by scripts/regression-mutation-check.sh,
# which refuses to patch a file with uncommitted changes: commit before the full gate.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 2

quick=0
case "${1:-}" in
  --quick) quick=1 ;;
  "") ;;
  *) sed -n '2,13p' "$0"; exit 2 ;;
esac

manifest=docs/formal/traces/expected.tsv
failed=0

if python3 -m unittest scripts/test_approval_trace.py >/dev/null 2>&1; then
  echo "PASS  converter tests"
else
  echo "FAIL  converter tests: python3 -m unittest scripts/test_approval_trace.py"
  failed=1
fi

# Every journal kept under docs/formal/traces has a known answer.
unlisted="$(find docs/formal/traces -name '*.json' | sort | while IFS= read -r journal; do
  grep -q "^${journal}	" "${manifest}" || echo "${journal}"
done)"
if [[ -z "${unlisted}" ]]; then
  echo "PASS  every journal under docs/formal/traces has an expected answer"
else
  echo "FAIL  journals with no expected answer in ${manifest}:"
  while IFS= read -r journal; do echo "      ${journal}"; done <<<"${unlisted}"
  failed=1
fi

log="$(mktemp "${TMPDIR:-/tmp}/approval-conform-gate.XXXXXX")" || exit 3
trap 'rm -f "${log}"' EXIT
while IFS=$'\t' read -r journal expected; do
  [[ -z "${journal}" || "${journal}" == \#* ]] && continue
  bash scripts/approval-conform.sh "${journal}" >"${log}" 2>&1
  status=$?
  case "${expected}" in
    pass) ((status == 0)) && got=pass || got="exit ${status}" ;;
    "fail journal") ((status == 1)) && grep -q '^FAIL  journal:' "${log}" && got="${expected}" || got="exit ${status}" ;;
    fail*)
      where="$(grep -oE '^FAIL  reply-[0-9]+: no behaviour matches; at most [0-9]+ of [0-9]+ lines matched, line [0-9]+' "${log}" |
        sed -E 's/^FAIL  (reply-[0-9]+).*, line ([0-9]+)$/fail \1 line \2/' | head -1)"
      ((status == 1)) && [[ -n "${where}" ]] && got="${where}" || got="exit ${status}"
      ;;
    *) got="unknown expectation" ;;
  esac
  if [[ "${got}" == "${expected}" ]]; then
    echo "PASS  ${journal}: ${expected}"
  else
    echo "FAIL  ${journal}: expected ${expected}, got ${got}"
    sed 's/^/      /' "${log}" | tail -6
    failed=1
  fi
done <"${manifest}"

if ((quick == 0)); then
  # A list, not an array: macOS's bash 3.2 has no mapfile.
  proofs="$(bash scripts/regression-mutation-check.sh --list | grep '^approval-conform-')"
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
