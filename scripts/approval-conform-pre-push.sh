#!/usr/bin/env bash
# The approval trace check before a push (docs/formal/README.md). .githooks/pre-push
# runs it with the remote's name and git's pre-push lines on stdin (githooks(5)).
#
# For each pushed ref whose new commits change the checker, the model or its
# journals, it runs `scripts/gate-approval-conform.sh --quick` on the pushed commit,
# in a temporary worktree: what is checked is what is pushed, not this checkout,
# whose uncommitted edits can neither hide a failure nor cause one. A push that
# changes only threads/mod.rs runs the converter's tests, which read its
# RECONCILIATION text. Any other push checks nothing here. Exit 1 if a check failed.
#
# The full gate, with its red proofs, patches files, so it is not run here.
set -uo pipefail

remote="${1:?usage: scripts/approval-conform-pre-push.sh REMOTE < pre-push lines}"
cd "$(dirname "$0")/.." || exit 2

journals=(
  docs/formal/ApprovalFlow.tla
  docs/formal/TraceApprovalFlow.tla
  docs/formal/traces
  scripts/approval_trace.py
  scripts/approval-conform.sh
  scripts/gate-approval-conform.sh
  scripts/test_approval_trace.py
  scripts/tlc.sh
  crates/hearth-control/tests/fixtures/approval_path_journal.json
)
converter=(crates/hearth-control/src/threads/mod.rs)

# The commits a pushed ref adds, as the eval guard counts them: what the remote's
# ref lacks, or, for a new ref, what no ref of the remote holds.
changes() { # changes LOCAL THEIRS PATH...
  local local_sha="$1" theirs="$2"
  shift 2
  if [[ ! "${theirs}" =~ ^0+$ ]] && git cat-file -e "${theirs}^{commit}" 2>/dev/null; then
    git rev-list -n 1 "${theirs}..${local_sha}" -- "$@"
  else
    git rev-list -n 1 "${local_sha}" --not "--remotes=${remote}" -- "$@"
  fi
}

failed=0
while read -r _ local_sha _ theirs; do
  [[ -z "${local_sha:-}" || "${local_sha}" =~ ^0+$ ]] && continue
  if [[ -n "$(changes "${local_sha}" "${theirs}" "${journals[@]}")" ]]; then
    what=(bash scripts/gate-approval-conform.sh --quick)
  elif [[ -n "$(changes "${local_sha}" "${theirs}" "${converter[@]}")" ]]; then
    what=(python3 -m unittest scripts/test_approval_trace.py)
  else
    continue
  fi
  tree="$(mktemp -d "${TMPDIR:-/tmp}/approval-conform-push.XXXXXX")" || exit 2
  if ! git worktree add --quiet --detach "${tree}" "${local_sha}"; then
    echo "approval trace check: could not check out ${local_sha}" >&2
    rm -rf "${tree}"
    exit 2
  fi
  echo "approval trace check on ${local_sha:0:12}: ${what[*]}"
  if (cd "${tree}" && "${what[@]}"); then
    echo "PASS  approval trace check on ${local_sha:0:12}"
  else
    echo "FAIL  approval trace check on ${local_sha:0:12}"
    failed=1
  fi
  git worktree remove --force "${tree}"
done

exit "${failed}"
