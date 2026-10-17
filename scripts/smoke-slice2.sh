#!/usr/bin/env bash
# Slice 2 acceptance: runs the three end-to-end smoke tests that together
# cover the plan's "done means" list, one after another (they share ports
# 8080 and 5556, so never in parallel), and reports each.
#
#   scripts/smoke-slice2.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs
#
#   smoke-login.sh  sign-in with a real provider, sessions, admin, logout
#   smoke-ssh.sh    a real machine through the API; certificates; grants
#   smoke-wake.sh   wake on connect, idle stop, wake again with disk intact
#
# Needs the same host as smoke-ssh.sh (KVM, ZFS, firecracker, hearth-host,
# Postgres with a CREATEDB role, Dex, release builds). About seven minutes.
set -uo pipefail

KERNEL="" SQUASH=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    *) sed -n '2,17p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,17p' "$0"; exit 2; }

here="$(cd "$(dirname "$0")" && pwd)"
logs=$(mktemp -d)
results=()
failed=0
run() { # run <name> <script> [args...]
  local name=$1; shift
  local start=$SECONDS
  if bash "$@" > "$logs/$name.log" 2>&1; then
    results+=("PASS  $name ($(grep -c '^PASS' "$logs/$name.log") checks, $((SECONDS - start)) s)")
  else
    results+=("FAIL  $name ($((SECONDS - start)) s), log: $logs/$name.log")
    failed=1
    grep -E '^FAIL' "$logs/$name.log" | sed 's/^/        /'
  fi
}

run login "$here/smoke-login.sh"
run ssh "$here/smoke-ssh.sh" --kernel "$KERNEL" --rootfs-squashfs "$SQUASH"
run wake "$here/smoke-wake.sh" --kernel "$KERNEL" --rootfs-squashfs "$SQUASH"

echo
printf '%s\n' "${results[@]}"
if [ "$failed" = 0 ]; then
  rm -rf "$logs"
  echo "SLICE 2 SMOKE PASSED"
else
  echo "SLICE 2 SMOKE FAILED (logs kept in $logs)"
  exit 1
fi
