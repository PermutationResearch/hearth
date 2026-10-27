#!/usr/bin/env bash
set -euo pipefail
unset RA_JIT_CACHE RA_JIT_CACHE_MAX HEARTH_RA_JIT_GC
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FIXTURE="$(mktemp -d "${TMPDIR:-/tmp}/hsm-rajit-gc-test.XXXXXX")"
trap 'rm -rf "$FIXTURE"' EXIT
mkdir "$FIXTURE/bin"
cat >"$FIXTURE/bin/ra-jit" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >>"$GC_CALLS"
printf '%s\n' "${RA_JIT_CACHE_MAX-<unset>}" >>"$GC_ENVIRONMENT"
case "$*" in
  'cache stats')
    bytes="${GC_BYTES:-200}"
    if [[ -n "${GC_AFTER_BYTES:-}" ]] && grep -q '^cargo ' "$GC_CALLS"; then bytes="$GC_AFTER_BYTES"; fi
    [[ "${GC_STATS_FAIL:-0}" == 0 ]] || exit 7
    printf 'format: %s\npacks: 2\npack bytes: %s\nopen packs: 1\nopen bytes: 50\ntemporary files: %s\nlimit bytes: %s\n' \
      "${GC_FORMAT:-3}" "$bytes" "${GC_TEMPS:-0}" "${GC_LIMIT:-100}"
    ;;
  'cache gc') exit "${GC_FAIL:-0}" ;;
  *) echo "unexpected command: $*" >&2; exit 90 ;;
esac
EOF
chmod +x "$FIXTURE/bin/ra-jit"
export PATH="$FIXTURE/bin:$PATH" GC_CALLS="$FIXTURE/calls" GC_ENVIRONMENT="$FIXTURE/environment" GC_WRAPPERS="$FIXTURE/wrappers"

run_gc() {
  : >"$GC_CALLS"
  bash "$ROOT/scripts/ra-jit.sh" gc "$@" >"$FIXTURE/out" 2>&1
}
require_gc() {
  if ! grep -qx 'cache gc' "$GC_CALLS"; then
    cat "$FIXTURE/out" >&2
    echo 'over-budget store must be collected with native ra-jit GC' >&2
    exit 1
  fi
}
forbid_gc() {
  if grep -qx 'cache gc' "$GC_CALLS"; then
    echo 'unexpected cache mutation' >&2
    exit 1
  fi
}

run_gc --if-needed || { cat "$FIXTURE/out" >&2; exit 1; }
require_gc
echo 'over-budget store collection passed'

GC_BYTES=100 run_gc --if-needed
forbid_gc
GC_LIMIT=off run_gc --if-needed
forbid_gc
GC_BYTES=100 GC_TEMPS=1 run_gc --if-needed
require_gc
echo 'warm under-budget store is left alone; temporary garbage triggers collection'

run_gc --dry-run
forbid_gc
grep -q 'pack bytes: 200' "$FIXTURE/out"
GC_BYTES=100 run_gc
require_gc
echo 'dry run and explicit collection passed'

for disabled in off 0 ''; do
  RA_JIT_CACHE="$disabled" run_gc --if-needed
  [[ ! -s "$GC_CALLS" ]] || { echo 'disabled cache must not be opened' >&2; exit 1; }
done
echo 'disabled cache passed'

for failure in stats gc invalid zero format; do
  status=0
  case "$failure" in
    stats) GC_STATS_FAIL=1 run_gc || status=$? ;;
    gc) GC_FAIL=9 run_gc || status=$? ;;
    invalid) GC_LIMIT=broken run_gc || status=$? ;;
    zero) GC_LIMIT=0 run_gc || status=$? ;;
    format) GC_FORMAT='2 (this ra-jit reads 3)' run_gc || status=$? ;;
  esac
  [[ "$status" != 0 ]] || { echo "$failure must report failure" >&2; exit 1; }
  case "$failure" in stats|invalid|zero|format) forbid_gc ;; esac
done
echo 'failures are reported without wiping the store'


GC_FORMAT='none (the directory has no store in it)' run_gc
forbid_gc
echo 'uninitialized store is left alone'

cat >"$FIXTURE/bin/cargo" <<'EOF'
#!/usr/bin/env bash
printf 'cargo %s\n' "$*" >>"$GC_CALLS"
printf 'workspace=%s\nconfig=%s\n' "${RUSTC_WORKSPACE_WRAPPER-<unset>}" "${CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER-<unset>}" >"$GC_WRAPPERS"
echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'
exit "${GC_CARGO_FAIL:-0}"
EOF
chmod +x "$FIXTURE/bin/cargo"
run_build() {
  : >"$GC_CALLS"
  bash "$ROOT/scripts/ra-jit.sh" test -p hearth-optchat --lib >"$FIXTURE/out" 2>&1
}
GC_BYTES=100 GC_AFTER_BYTES=200 run_build
require_gc
grep -qx 'cargo ra-jit test -p hearth-optchat --lib' "$GC_CALLS"
echo 'Hearth Cargo routing and collection after store growth passed'

GC_BYTES=100 run_build
forbid_gc
GC_FAIL=9 run_build
grep -q 'GC failed' "$FIXTURE/out"
status=0
GC_CARGO_FAIL=101 run_build || status=$?
[[ "$status" == 101 ]] || { echo 'Cargo failure must be preserved' >&2; exit 1; }
HEARTH_RA_JIT_GC=0 run_build
[[ "$(cat "$GC_CALLS")" == 'cargo ra-jit test -p hearth-optchat --lib' ]] || {
  echo 'automatic GC opt-out was ignored' >&2; exit 1
}
echo 'warm under-budget stores, GC failures, Cargo failures and opt-out passed'

: >"$GC_CALLS"
bash "$ROOT/scripts/ra-jit.sh" --help >"$FIXTURE/out"
[[ ! -s "$GC_CALLS" ]] || { echo 'help mutated the cache' >&2; exit 1; }
status=0
bash "$ROOT/scripts/ra-jit.sh" clean >"$FIXTURE/out" 2>&1 || status=$?
[[ "$status" == 64 && ! -s "$GC_CALLS" ]] || { echo 'clean must be refused' >&2; exit 1; }
echo 'help and unsupported command handling passed'

# The store already holds more than ra-jit's adaptive limit; Hearth commands
# must use a warm-cache budget while honoring a caller's explicit setting.
: >"$GC_ENVIRONMENT"
run_gc --dry-run
[[ "$(head -1 "$GC_ENVIRONMENT")" == 4G ]] || { echo 'Hearth must default to a 4G cache budget' >&2; exit 1; }
: >"$GC_ENVIRONMENT"
RA_JIT_CACHE_MAX=6G run_gc --dry-run
[[ "$(head -1 "$GC_ENVIRONMENT")" == 6G ]] || { echo 'explicit cache budget must be preserved' >&2; exit 1; }
: >"$GC_ENVIRONMENT"
RA_JIT_CACHE_MAX=off run_gc --dry-run
[[ "$(head -1 "$GC_ENVIRONMENT")" == off ]] || { echo 'explicit unbounded setting must be preserved' >&2; exit 1; }
echo 'shared cache budget and explicit overrides passed'

# Focused checks must honor Cargo's target selection and use ordinary rustc.
: >"$GC_CALLS"
RUSTC_WORKSPACE_WRAPPER=/fake/jit CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER=/fake/jit \
  bash "$ROOT/scripts/ra-jit.sh" check -p hearth-control --lib >"$FIXTURE/out" 2>&1
grep -qx 'cargo check -p hearth-control --lib' "$GC_CALLS" || { echo 'focused check must use Cargo' >&2; exit 1; }
grep -qx 'workspace=' "$GC_WRAPPERS"
grep -qx 'config=' "$GC_WRAPPERS"
grep -q 'ordinary Cargo' "$FIXTURE/out"
echo 'focused check bypasses the JIT workspace wrapper'

: >"$GC_CALLS"
HEARTH_RA_JIT_CHECK=1 bash "$ROOT/scripts/ra-jit.sh" check -p hearth-control --lib >"$FIXTURE/out" 2>&1
grep -qx 'cargo ra-jit check -p hearth-control --lib' "$GC_CALLS" || { echo 'explicit JIT check opt-in ignored' >&2; exit 1; }
echo 'explicit JIT check opt-in passed'

status=0
GC_CARGO_FAIL=101 bash "$ROOT/scripts/ra-jit.sh" check -p hearth-control --lib >"$FIXTURE/out" 2>&1 || status=$?
[[ "$status" == 101 ]] || { echo 'focused Cargo check failure status must be preserved' >&2; exit 1; }
echo 'focused check failure status passed'
