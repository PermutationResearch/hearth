#!/usr/bin/env bash
# Hearth's local ra-jit edit loop and native function-store maintenance.
# GC never deletes Cargo target artifacts or restarts a daemon.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# The shared store's observed working set exceeds ra-jit's adaptive default.
# Keep its current packs with room for growth; callers can choose another limit.
export RA_JIT_CACHE_MAX="${RA_JIT_CACHE_MAX-4G}"

usage() {
  cat <<'EOF'
usage: bash scripts/ra-jit.sh build|run|test|check [Cargo flags...]
       bash scripts/ra-jit.sh gc [--dry-run|--if-needed]
       bash scripts/ra-jit.sh status | stop
       bash scripts/ra-jit.sh restart -- build|run|test [Cargo flags...]
       bash scripts/ra-jit.sh restore-checkpoint CHECKPOINT

GC uses ra-jit's native LRU collector and reports evicted and retained bytes.
RA_JIT_CACHE selects the store; RA_JIT_CACHE_MAX selects its disk budget.
HEARTH_RA_JIT_GC=0 disables automatic maintenance around Cargo commands.
Checks use ordinary Cargo; HEARTH_RA_JIT_CHECK=1 opts into the JIT checker.
EOF
}

collect_store() {
  local mode="${1:-collect}" stats format bytes limit temporaries store
  if [[ $# -gt 1 ]]; then usage >&2; return 64; fi
  case "$mode" in
    collect|--if-needed|--dry-run) ;;
    *) usage >&2; return 64 ;;
  esac
  # These are ra-jit's own spellings for a disabled function store. An unset
  # RA_JIT_CACHE uses its normal user-wide store, shared across checkouts.
  if [[ "${RA_JIT_CACHE+x}" == x ]]; then
    case "$RA_JIT_CACHE" in
      ''|off|0)
        [[ "$mode" == --if-needed ]] || echo 'Hearth ra-jit disk GC: store disabled'
        return 0
        ;;
    esac
  fi

  store="${RA_JIT_CACHE:-${XDG_CACHE_HOME:-${HOME}/.cache}/ra-jit/store}"
  if [[ "$mode" != --if-needed ]]; then
    printf 'Hearth ra-jit disk GC: store %s\n' "$store"
  fi

  # Query the executable instead of duplicating its paths, format, or adaptive
  # disk budget. stats reads metadata only and does not open or reset the store.
  stats="$(ra-jit cache stats)" || return $?
  format="$(awk -F ': ' '$1 == "format" { print $2 }' <<<"$stats")"
  if [[ "$format" == 'none (the directory has no store in it)' ]]; then
    [[ "$mode" == --if-needed ]] || printf '%s\n' "$stats" 'Hearth ra-jit disk GC: no initialized store; leaving it alone'
    return 0
  fi
  if [[ ! "$format" =~ ^[0-9]+$ ]]; then
    # Native GC can reset an older store during claim(). Maintenance must not
    # silently turn an executable/store version mismatch into a cold cache.
    echo 'Hearth ra-jit disk GC: incompatible or unrecognized store format; leaving it alone' >&2
    return 65
  fi
  bytes="$(awk -F ': ' '$1 == "pack bytes" { print $2 }' <<<"$stats")"
  limit="$(awk -F ': ' '$1 == "limit bytes" { print $2 }' <<<"$stats")"
  temporaries="$(awk -F ': ' '$1 == "temporary files" { print $2 }' <<<"$stats")"
  if [[ ! "$bytes" =~ ^[0-9]+$ || ! "$temporaries" =~ ^[0-9]+$ ||
    ( "$limit" != off && ! "$limit" =~ ^[0-9]+$ ) ]]; then
    echo 'Hearth ra-jit disk GC: unrecognized cache stats; leaving the store alone' >&2
    return 65
  fi
  if [[ "$limit" != off ]] && (( limit == 0 )); then
    echo 'Hearth ra-jit disk GC: refusing a zero-byte budget that would empty the warm store; set RA_JIT_CACHE_MAX to a positive size' >&2
    return 78
  fi
  if [[ "$mode" == --dry-run ]]; then
    printf '%s\n' "$stats" 'Hearth ra-jit disk GC: dry run; no collection performed'
    return 0
  fi
  if [[ "$mode" == --if-needed ]] && (( temporaries == 0 )); then
    if [[ "$limit" == off ]] || (( bytes <= limit )); then
      return 0
    fi
  fi

  # Native GC owns the collection lock, adopts only unlocked abandoned writers,
  # removes old unlocked temporaries, and evicts the least recently used packs.
  # Mapped packs remain readable by running workers even if their names go away.
  printf 'Hearth ra-jit disk GC: collecting %s (%s packed bytes; budget %s)\n' "$store" "$bytes" "$limit" >&2
  ra-jit cache gc
}

maintain_store() {
  if [[ "${HEARTH_RA_JIT_GC:-1}" != 0 ]]; then
    if ! collect_store --if-needed; then
      echo 'Hearth ra-jit: disk GC failed; build exit status is preserved.' >&2
    fi
  fi
}

command="${1:---help}"
[[ $# == 0 ]] || shift
case "$command" in
  --help|-h) usage ;;
  gc) collect_store "$@" ;;
  status) exec ra-jit status "$@" ;;
  stop)
    [[ $# == 0 ]] || { usage >&2; exit 64; }
    exec python3 "${ROOT}/scripts/ra-jit-safe-stop.py" stop
    ;;
  restore-checkpoint)
    [[ $# == 1 ]] || { usage >&2; exit 64; }
    exec python3 "${ROOT}/scripts/ra-jit-safe-stop.py" restore "$1"
    ;;
  restart)
    [[ "${1:-}" == -- && $# -ge 2 ]] || { usage >&2; exit 64; }
    shift
    case "$1" in build|b|run|r|test|t) ;; *) usage >&2; exit 64 ;; esac
    python3 "${ROOT}/scripts/ra-jit-safe-stop.py" stop
    exec bash "$0" "$@"
    ;;
  check|c)
    maintain_store
    status=0
    if [[ "${HEARTH_RA_JIT_CHECK:-0}" == 1 ]]; then
      cargo ra-jit "$command" "$@" || status=$?
    else
      echo 'Hearth ra-jit: using ordinary Cargo for the requested check; set HEARTH_RA_JIT_CHECK=1 to try the JIT checker.' >&2
      RUSTC_WORKSPACE_WRAPPER= CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER= \
        cargo "$command" "$@" || status=$?
    fi
    if (( status == 0 )); then maintain_store; fi
    exit "$status"
    ;;
  build|b|run|r|test|t)
    maintain_store
    status=0
    cargo ra-jit "$command" "$@" || status=$?
    if (( status == 0 )); then maintain_store; fi
    exit "$status"
    ;;
  *) usage >&2; exit 64 ;;
esac
