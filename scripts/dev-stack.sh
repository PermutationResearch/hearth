#!/usr/bin/env bash
# A local stack for working on the web console: Dex with one admin user and
# hearth-control on 127.0.0.1:8080, until interrupted. Run where Postgres and
# Dex are (the Lima VM); forward ports 8080 and 5556 to reach it from a
# browser elsewhere.
#
#   scripts/dev-stack.sh [--console-dir web/console/dist]
#
# Prints the sign-in URL. The throwaway password for alice@example.test is
# written to $WORK/password (mode 0600); the path is printed.
set -euo pipefail

CONSOLE_DIR=""
while [ $# -gt 0 ]; do
  case "$1" in
    --console-dir) CONSOLE_DIR="$(cd "$2" && pwd)"; shift 2 ;;
    *) sed -n '2,11p' "$0"; exit 2 ;;
  esac
done

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap 'e2e_cleanup; rm -rf "$WORK"' EXIT INT TERM

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
e2e_start_dex "alice:$ALICE_ID"
if [ -n "$CONSOLE_DIR" ]; then
  # e2e_start_control writes the config; add console_dir before it starts.
  E2E_EXTRA_CONFIG="console_dir = \"$CONSOLE_DIR\""
fi
E2E_EXTRA_CONFIG="${E2E_EXTRA_CONFIG:-}" e2e_start_control "$ALICE_ID"
install -m 600 /dev/null "$WORK/password"
printf '%s\n' "$E2E_PASSWORD" > "$WORK/password"

echo "hearth-control: $E2E_SERVER  (sign in: $E2E_SERVER/auth/web/login?return_to=/)"
echo "user: alice@example.test (instance admin); password in $WORK/password"
echo "logs: $WORK/control.log $WORK/dex.log"
wait
