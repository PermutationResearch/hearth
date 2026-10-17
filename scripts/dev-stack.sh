#!/usr/bin/env bash
# A local stack for working on the web console: Dex with two users and
# hearth-control on 127.0.0.1:8080, until interrupted. Run where Postgres and
# Dex are (the Lima VM); forward ports 8080 and 5556 to reach it from a
# browser elsewhere.
#
#   scripts/dev-stack.sh [--console-dir web/console/dist]
#                        [--kernel vmlinux --rootfs-squashfs ubuntu.squashfs]
#
# With --kernel and --rootfs-squashfs it also sets up a real host (the same
# throwaway ZFS pool and hearth-host root as the smoke tests, so never run it
# beside one), enrolls it with image "ubuntu", and makes team "acme" owned by
# alice with bob as a member, so machines can be created, started and shared
# from the browser. Needs the release builds and an installed hearth-host.
#
# Stop it with Ctrl-C, or `kill -TERM` when started in the background (background
# jobs ignore SIGINT); either way it removes the host, pool and database.
#
# Prints the sign-in URL. The throwaway password for alice@example.test and
# bob@example.test is written to $WORK/password (mode 0600); the path is printed.
set -euo pipefail

CONSOLE_DIR="" KERNEL="" SQUASH=""
while [ $# -gt 0 ]; do
  case "$1" in
    --console-dir) CONSOLE_DIR="$(cd "$2" && pwd)"; shift 2 ;;
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    *) sed -n '2,20p' "$0"; exit 2 ;;
  esac
done
if { [ -n "$KERNEL" ] && [ -z "$SQUASH" ]; } || { [ -z "$KERNEL" ] && [ -n "$SQUASH" ]; }; then
  echo "--kernel and --rootfs-squashfs go together" >&2; exit 2
fi

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap 'e2e_cleanup; sudo rm -rf "$WORK"' EXIT INT TERM

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
[ -n "$KERNEL" ] && e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
if [ -n "$CONSOLE_DIR" ]; then
  # e2e_start_control writes the config; add console_dir before it starts.
  E2E_EXTRA_CONFIG="console_dir = \"$CONSOLE_DIR\""
fi
E2E_EXTRA_CONFIG="${E2E_EXTRA_CONFIG:-}" e2e_start_control "$ALICE_ID" "$E2E_HH"
if [ -n "$KERNEL" ]; then
  e2e_enroll_host
  as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
  e2e_login "$WORK/alice" alice@example.test >/dev/null
  e2e_login "$WORK/bob" bob@example.test >/dev/null
  as "$WORK/alice" team create acme Acme >/dev/null
  as "$WORK/alice" team add acme bob@example.test --role member >/dev/null
  echo "host enrolled with image ubuntu; team acme: alice (owner), bob (member)"
fi
install -m 600 /dev/null "$WORK/password"
printf '%s\n' "$E2E_PASSWORD" > "$WORK/password"

echo "hearth-control: $E2E_SERVER  (sign in: $E2E_SERVER/auth/web/login?return_to=/)"
echo "users: alice@example.test (instance admin), bob@example.test; password in $WORK/password"
echo "logs: $WORK/control.log $WORK/dex.log"
wait
