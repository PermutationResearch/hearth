#!/bin/sh
# Install Hearth's commit and push gates into this checkout's hooks directory.
# Hooks are not tracked, so every clone and every ovnfs checkout runs this once;
# scripts/check-git-hooks.sh verifies the result.
#
# The hooks are two-line shims rather than `core.hooksPath`, so a checkout keeps
# whatever else lives in its own hooks directory.
set -eu
cd "$(dirname "$0")/.."
hooks=$(git rev-parse --git-path hooks)
mkdir -p "$hooks"

# Write one shim, refusing to overwrite a hook Hearth did not write.
hook() {
  target=$hooks/$1
  marker=$2
  if [ -e "$target" ] && ! grep -Fxq "$marker" "$target"; then
    printf 'refuse: %s exists and is not Hearth'"'"'s hook\n' "$target" >&2
    exit 1
  fi
  printf '#!/bin/sh\n%s\n' "$marker" >"$target"
  chmod +x "$target"
}

hook pre-commit 'exec bash scripts/check-before-commit.sh'
hook pre-push 'exec .githooks/pre-push "$@"'

exec bash scripts/check-git-hooks.sh
