#!/usr/bin/env bash
# The gate for guest egress (docs/plans/guest-egress.md): crates/hearth-egress,
# hearth-host's TAP rules, slot events and log RPC, the control plane's ingest
# and route, the console's list, and the NixOS modules' egress settings.
# The control-plane tests need HEARTH_TEST_DATABASE_URL; the Lima VM sets it.
# What must hold before an egress PR is reviewed. Each step prints PASS or
# FAIL; the exit status is the number of failed steps, capped at 1.
#
#   scripts/gate-egress.sh            format, clippy, tests, NixOS eval, every egress red proof
#   scripts/gate-egress.sh --quick    format, clippy, tests and NixOS eval; no red proofs
#
# The NixOS step evaluates deploy/nixos's and images/nixos's checks (nothing
# is built) and is skipped, and said so, where `nix` is not installed.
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

step "format" "${cargo[@]}" fmt -p hearth-egress -p hearth-host -p hearth-control --check
step "clippy" "${cargo[@]}" clippy --locked --offline -p hearth-egress -p hearth-host -p hearth-control --all-targets -- -D warnings
step "egress tests" "${cargo[@]}" test --locked --offline -p hearth-egress -- --include-ignored
step "host network tests" "${cargo[@]}" test --locked --offline -p hearth-host --test network_isolation
step "dispatcher proxy tests" "${cargo[@]}" test --locked --offline -p hearth-host --test egress_env
step "host log tests" "${cargo[@]}" test --locked --offline -p hearth-host --test egress_log
step "control ingest tests" "${cargo[@]}" test --locked --offline -p hearth-control --test it_platform egress_ingest::
step "control route tests" "${cargo[@]}" test --locked --offline -p hearth-control --test it_platform egress_api::
step "control approval tests" "${cargo[@]}" test --locked --offline -p hearth-control --test it_platform egress_allow::
step "session proxy tests" "${cargo[@]}" test --locked --offline -p hearth-guest-session --test proxy_env

if [[ -d web/console/node_modules/.bin ]]; then
  console_tests() { (cd web/console && npx vitest run tests/machine-outbound.test.tsx tests/egress-approvals.test.tsx); }
  step "console outbound tests" console_tests
else
  echo "SKIP  console outbound tests: web/console has no node_modules"
fi

nixos_eval() {
  local system out
  for flake in deploy/nixos images/nixos; do
    for system in aarch64-linux x86_64-linux; do
      out=$(cd "${flake}" && nix --extra-experimental-features 'nix-command flakes' \
        eval --no-write-lock-file ".#evalChecks.${system}" --json 2>&1 | tail -1)
      echo "${flake} ${system}: ${out}"
      [[ "${out}" == *'"failures":[]'*'"ok":true'* ]] || return 1
    done
  done
}
if command -v nix >/dev/null 2>&1; then
  step "nixos eval" nixos_eval
else
  echo "SKIP  nixos eval: nix is not installed"
fi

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
