#!/usr/bin/env bash
# Run the .pre-commit-config.yaml hooks the way this shared working tree needs.
# Adapted from Company OS scripts/check-before-commit.sh.
#
#   scripts/check-before-commit.sh              # staged files (what a commit would check)
#   scripts/check-before-commit.sh FILE...      # these files
#   scripts/check-before-commit.sh --all        # every tracked and untracked file
#   scripts/check-before-commit.sh --range BASE # files changed in BASE..HEAD
#
# Always passes --files: in every other mode pre-commit stashes unstaged edits
# that other sessions may be writing.
#
# pre-commit also fails any hook during which the working tree changed, and
# blames that hook ("files were modified by this hook"). None of these hooks
# write files, so here that means another session saved a file mid-run. Those
# runs are retried; a real failure is reported at once.

if ! command -v pre-commit >/dev/null 2>&1; then
  printf '%s\n' '[pre-commit] pre-commit is not installed, so commit checks cannot run.' \
    '  Install it: uv tool install pre-commit && brew install gitleaks shellcheck' >&2
  exit 1
fi

root=$(git rev-parse --show-toplevel) || exit 1
list=$(mktemp) || exit 1
log=$(mktemp) || exit 1
trap 'rm -f "$list" "$log"' EXIT

# Paths git lists are repository-relative, so those modes run from the root.
# Explicit FILE arguments stay relative to where the caller stands.
case "${1:-}" in
  "")
    cd "$root" || exit 1
    git diff --cached --name-only --diff-filter=ACMR -z >"$list" ;;
  --all)
    cd "$root" || exit 1
    git ls-files -z --cached --others --exclude-standard \
      | while IFS= read -r -d '' f; do [ -e "$f" ] && printf '%s\0' "$f"; done >"$list" ;;
  --range)
    [ -n "${2:-}" ] || { printf 'check-before-commit: --range needs a base ref\n' >&2; exit 2; }
    cd "$root" || exit 1
    git diff --name-only --diff-filter=ACMR -z "$2" HEAD >"$list" ;;
  *)
    for file do printf '%s\0' "$file"; done >"$list" ;;
esac

if [ ! -s "$list" ]; then
  printf 'check-before-commit: no files to check.\n'
  exit 0
fi

color=never
[ -t 1 ] && color=always

attempt=1
while :; do
  xargs -0 pre-commit run --color "$color" --files <"$list" >"$log" 2>&1
  status=$?
  if [ "$status" -eq 0 ]; then
    cat "$log"
    exit 0
  fi
  if grep -q 'exit code:' "$log" || ! grep -q 'files were modified by this hook' "$log"; then
    cat "$log"
    exit 1
  fi
  if [ "$attempt" -ge 3 ]; then
    cat "$log"
    printf '%s\n' '[pre-commit] Files kept changing during all 3 runs, so another session is still writing.' \
      '  No hook reported a problem. Re-run when that session is idle.' >&2
    exit 1
  fi
  printf '[pre-commit] Another session changed files during the run; retrying (%s/3).\n' "$attempt" >&2
  attempt=$((attempt + 1))
  sleep 1
done
