#!/usr/bin/env bash
# Proves committed regression tests still catch the defects they guard.
#
# Each tests/mutations/<name>/ directory holds:
#   defect.patch  one deliberate bug, as `git diff` output
#   check         shell commands, run from the repository root, that run the guarding test
#   expect        optional extended regex the failing output must match, so a crash or
#                 syntax error is not mistaken for the test catching the defect
#
# For every mutation the check must pass on the clean tree and fail with the defect
# applied. The patched files must be clean before the run and are restored afterwards.
#
#   bash scripts/regression-mutation-check.sh            # every mutation
#   bash scripts/regression-mutation-check.sh NAME...    # selected mutations
#   bash scripts/regression-mutation-check.sh --list
#
# Exit status: 0 every defect caught; 1 a defect survived or a mutation is broken;
# 2 usage error or a patched file has uncommitted changes.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
cd "${root}"
mutations="${REGRESSION_MUTATIONS_DIR:-${root}/tests/mutations}"
logs="$(mktemp -d "${TMPDIR:-/tmp}/regression-mutations.XXXXXX")"

applied=""
restore() {
  if [[ -n "${applied}" ]]; then
    git apply -R "${applied}"
    applied=""
  fi
}
trap 'restore' EXIT
trap 'restore; exit 130' INT TERM

available() {
  local dir
  for dir in "${mutations}"/*/; do
    [[ -f "${dir}defect.patch" ]] && basename "${dir}"
  done
}

if [[ "${1:-}" == "--list" ]]; then
  available
  exit 0
fi

selected=("$@")
if ((${#selected[@]} == 0)); then
  while IFS= read -r name; do selected+=("${name}"); done < <(available)
fi
if ((${#selected[@]} == 0)); then
  echo "regression-mutation-check: no mutations under ${mutations}" >&2
  exit 2
fi

for name in "${selected[@]}"; do
  if [[ ! -f "${mutations}/${name}/defect.patch" || ! -f "${mutations}/${name}/check" ]]; then
    echo "regression-mutation-check: ${name} needs defect.patch and check under ${mutations}/${name}" >&2
    exit 2
  fi
  targets=()
  while IFS= read -r path; do targets+=("${path}"); done < <(git apply --numstat "${mutations}/${name}/defect.patch" | cut -f3)
  if [[ -n "$(git status --porcelain -- "${targets[@]}")" ]]; then
    echo "regression-mutation-check: ${name} patches files with uncommitted changes; commit or set them aside first:" >&2
    git status --short -- "${targets[@]}" >&2
    exit 2
  fi
done

failures=0
for name in "${selected[@]}"; do
  dir="${mutations}/${name}"
  log="${logs}/${name}"

  if ! git apply --check "${dir}/defect.patch" 2>"${log}.apply"; then
    echo "BROKEN    ${name}: defect.patch no longer applies (see ${log}.apply)"
    failures=$((failures + 1))
    continue
  fi

  if ! bash "${dir}/check" >"${log}.baseline" 2>&1; then
    echo "BROKEN    ${name}: check fails on the clean tree (see ${log}.baseline)"
    failures=$((failures + 1))
    continue
  fi

  git apply "${dir}/defect.patch"
  applied="${dir}/defect.patch"
  status=0
  bash "${dir}/check" >"${log}.mutated" 2>&1 || status=$?
  restore

  targets=()
  while IFS= read -r path; do targets+=("${path}"); done < <(git apply --numstat "${dir}/defect.patch" | cut -f3)
  if [[ -n "$(git status --porcelain -- "${targets[@]}")" ]]; then
    echo "regression-mutation-check: ${name} did not restore cleanly:" >&2
    git status --short -- "${targets[@]}" >&2
    exit 1
  fi

  if ((status == 0)); then
    echo "SURVIVED  ${name}: check still passes with the defect applied (see ${log}.mutated)"
    failures=$((failures + 1))
  elif [[ -f "${dir}/expect" ]] && ! grep -Eq -f "${dir}/expect" "${log}.mutated"; then
    echo "BROKEN    ${name}: check failed without the expected output; it may have crashed (see ${log}.mutated)"
    failures=$((failures + 1))
  else
    echo "CAUGHT    ${name}"
  fi
done

if ((failures > 0)); then
  echo "regression-mutation-check: ${failures} of ${#selected[@]} mutations not caught; logs in ${logs}" >&2
  exit 1
fi
rm -rf "${logs}"
echo "regression-mutation-check: all ${#selected[@]} defects caught"
