#!/usr/bin/env bash
# Slice 2 step 3 smoke test: sign in with a real OpenID provider (Dex).
# Run as a user with a Postgres role that has CREATEDB (local socket).
#
#   scripts/smoke-login.sh
#
# Starts Dex and hearth-control on loopback, runs `hearth login --no-browser`,
# and plays the browser with curl through Dex's login form and back to the
# CLI's loopback listener. Then checks the session, admin status, an API call
# and logout. No test-only shortcut exists in the product; this is the flow a
# person uses. DEX and CARGO_TARGET_DIR override the binaries' locations.
set -euo pipefail

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap 'e2e_cleanup; rm -rf "$WORK"' EXIT
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
e2e_start_dex "alice:$ALICE_ID"
e2e_start_control "$ALICE_ID"
pass "the API refuses requests without a session"

export XDG_CONFIG_HOME="$WORK/alice"
if e2e_login "$XDG_CONFIG_HOME" alice@example.test; then
  pass "hearth login completed: $(cat "$XDG_CONFIG_HOME/login.out")"
else
  fail "hearth login failed: $(cat "$XDG_CONFIG_HOME/login.err")"
fi
case "$E2E_LOGIN_FORM" in /dex/auth/local/login*) pass "the link led to the provider's login form" ;; *) fail "no Dex form ($E2E_LOGIN_FORM)" ;; esac
case "$E2E_LOGIN_FINAL" in http://127.0.0.1:*/callback\?code=*) pass "the browser ended at the CLI's loopback listener" ;; *) fail "browser ended at $E2E_LOGIN_FINAL" ;; esac

mode=$(stat -c '%a' "$XDG_CONFIG_HOME/hearth/session.json" 2>/dev/null || echo missing)
[ "$mode" = 600 ] && pass "the session file is readable only by its owner" || fail "session file mode $mode"

ME=$("$HEARTH" whoami)
[ "$(echo "$ME" | jq -r .user.email)" = alice@example.test ] && pass "whoami shows the signed-in user" || fail "whoami: $ME"
[ "$(echo "$ME" | jq -r .user.instance_admin)" = true ] && pass "the admin named by sub in the config is an instance admin" || fail "instance_admin: $ME"

if "$HEARTH" team create acme "Acme" >/dev/null && "$HEARTH" team list | grep -q '^acme .*owner'; then
  pass "an instance admin creates a team and owns it"
else
  fail "team create/list"
fi
"$HEARTH" machine list acme > /dev/null && pass "machine list works with the session" || fail "machine list"

"$HEARTH" logout > /dev/null
if "$HEARTH" whoami > /dev/null 2>&1; then fail "whoami still works after logout"; else pass "logout ends the session"; fi
revoked=$(psql -h /var/run/postgresql -d "$E2E_DB" -tAc "SELECT count(*) FROM sessions WHERE revoked_at IS NOT NULL")
[ "$revoked" = 1 ] && pass "the session is revoked server-side" || fail "revoked sessions: $revoked"

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -20 "$WORK/control.log"; tail -20 "$WORK/dex.log"; exit 1
fi
