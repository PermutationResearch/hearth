#!/usr/bin/env bash
# The gate for the build cache (docs/plans/build-cache.md): crates/hearth-nix-cache.
# What must hold before a build-cache PR is reviewed. Each step prints PASS, FAIL or
# SKIP; the exit status is the number of failed steps, capped at 1.
#
#   scripts/gate-build-cache.sh            format, clippy, tests, stock Nix, every red proof
#   scripts/gate-build-cache.sh --quick    format, clippy, tests and stock Nix; no red proofs
#
# Cargo runs in the Lima VM through scripts/lima-dev.sh, like every other Rust check
# here. HEARTH_BUILD_CACHE_CARGO names another cargo instead: hearth-nix-cache has no
# Linux-only dependency, so a plain cargo on any Unix host builds it.
#
# The stock Nix step is skipped, and says so, where `nix` is not installed or cargo is not
# local: it runs the crate on files in a temporary directory here. So under Lima this gate
# does not require it, and a PR's evidence must say where it last ran.
#
# The red proofs are tests/mutations/build-cache-*, replayed by
# scripts/regression-mutation-check.sh, which refuses to patch a file with uncommitted
# changes: commit before running the full gate.
set -uo pipefail

root="$(git rev-parse --show-toplevel)"
cd "${root}"
read -r -a cargo <<<"${HEARTH_BUILD_CACHE_CARGO:-bash scripts/lima-dev.sh cargo}"
export HEARTH_BUILD_CACHE_CARGO="${cargo[*]}"

quick=0
case "${1:-}" in
  --quick) quick=1 ;;
  "") ;;
  *) sed -n '2,7p' "$0"; exit 2 ;;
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

# A filtered or empty run is not evidence: fail unless tests actually ran.
tests_ran() {
  local out status
  out=$("${cargo[@]}" test --locked --offline -j 2 -p hearth-nix-cache 2>&1)
  status=$?
  printf '%s\n' "${out}"
  grep -Eq 'running [1-9][0-9]* tests?' <<<"${out}" || { echo 'zero tests ran' >&2; return 3; }
  return "${status}"
}

step format "${cargo[@]}" fmt -p hearth-nix-cache -- --check
step clippy "${cargo[@]}" clippy --locked --offline -j 2 -p hearth-nix-cache --all-targets -- -D warnings
step tests tests_ran

if ! command -v nix >/dev/null 2>&1; then
  echo "SKIP  stock Nix: nix is not installed"
elif [[ "${cargo[*]}" == *lima-dev* ]]; then
  echo "SKIP  stock Nix: HEARTH_BUILD_CACHE_CARGO must name a local cargo for this step"
else
  step "stock Nix" python3 scripts/nix-cache-differential.py
fi

if (( quick )); then
  echo "SKIP  red proofs: --quick"
else
  proofs=()
  for dir in tests/mutations/build-cache-*/; do
    proofs+=("$(basename "${dir}")")
  done
  step "red proofs (${#proofs[@]})" bash scripts/regression-mutation-check.sh "${proofs[@]}"
fi

exit "${failed}"
