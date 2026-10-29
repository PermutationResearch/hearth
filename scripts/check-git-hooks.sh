#!/bin/sh
# Verify that this checkout runs Hearth's commit and push gates.
set -eu
cd "$(dirname "$0")/.."
hooks_dir=$(git rev-parse --git-path hooks)
for hook in pre-commit pre-push; do
  if [ ! -x "$hooks_dir/$hook" ]; then
    printf 'FAIL: %s is missing or not executable\n' "$hooks_dir/$hook" >&2
    exit 1
  fi
done
if ! grep -Fxq 'exec bash scripts/check-before-commit.sh' "$hooks_dir/pre-commit"; then
  printf 'FAIL: pre-commit does not invoke the Hearth commit checks\n' >&2
  exit 1
fi
if ! grep -Fxq 'exec .githooks/pre-push "$@"' "$hooks_dir/pre-push"; then
  printf 'FAIL: pre-push does not invoke the Hearth push checks\n' >&2
  exit 1
fi
printf 'PASS: Hearth pre-commit and pre-push hooks are installed\n'
