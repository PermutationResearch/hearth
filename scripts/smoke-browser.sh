#!/usr/bin/env bash
# The smoke tests' browser helper against a real provider and control plane: real
# Dex sign-in, real session cookies, the real Origin and CSRF checks, and the gates
# of docs/decisions/decisions-need-a-browser.md. No host, VM or root is needed, so
# nothing here starts a machine; that is for the smoke tests that use the helper.
#
#   scripts/smoke-browser.sh
#
# Run as a user with a Postgres role that has CREATEDB (local socket). DEX and
# CARGO_TARGET_DIR override the binaries' locations.
set -euo pipefail

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap e2e_on_exit EXIT
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
check() { local what="$1"; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
expect() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1: expected [$2], got [$3]"; fi; }
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }

ALICE="$WORK/alice"
BOB="$WORK/bob"
e2e_start_dex "alice:08a8684b-db88-4b73-90a9-3cd1661f5466" "bob:5c9d6d50-6f4b-4b3f-8e55-0a4f7f6f2a11"
e2e_start_control 08a8684b-db88-4b73-90a9-3cd1661f5466

# e2e_seed_team signs both in with the CLI, then adds bob from alice's browser.
e2e_seed_team
check "alice signed in through Dex in a browser" test -s "$ALICE/browser-csrf"
expect "the browser could add bob to the team" member \
  "$(sql "SELECT m.role FROM team_members m JOIN users u ON u.id = m.user_id WHERE u.email = 'bob@example.test'")"

TOKEN=$(jq -r .token "$ALICE/hearth/session.json")
by_token() { # by_token <method> <path> [json]: prints status then the reply's code
  local status
  status=$(curl -sS -o "$WORK/token-reply" -w '%{http_code}' -X "$1" -H "Authorization: Bearer $TOKEN" \
    -H 'Content-Type: application/json' ${3:+--data "$3"} "$E2E_SERVER$2")
  printf '%s %s' "$status" "$(jq -r '.code // empty' "$WORK/token-reply" 2>/dev/null)"
}
MEMBER=/api/v1/teams/acme/members/bob@example.test
MACHINES=/api/v1/teams/acme/machines

# --- what the token is refused, the browser gets past ------------------------------------
expect "alice's token cannot change a role" "403 browser_required" \
  "$(by_token PATCH "$MEMBER" '{"role":"admin"}')"
expect "and bob is still a member" member \
  "$(sql "SELECT m.role FROM team_members m JOIN users u ON u.id = m.user_id WHERE u.email = 'bob@example.test'")"
expect "her browser can" 204 "$(e2e_browser_status "$ALICE" PATCH "$MEMBER" '{"role":"admin"}')"
expect "and bob is an admin" admin \
  "$(sql "SELECT m.role FROM team_members m JOIN users u ON u.id = m.user_id WHERE u.email = 'bob@example.test'")"
expect "her browser can change it back" 204 "$(e2e_browser_status "$ALICE" PATCH "$MEMBER" '{"role":"member"}')"

# Past the gate, with no host to run on: anything but the gate's refusal shows it got there.
expect "her token cannot create a machine" "403 browser_required" \
  "$(by_token POST "$MACHINES" '{"name":"dev","image":"ubuntu"}')"
created=$(e2e_browser_status "$ALICE" POST "$MACHINES" '{"name":"dev","image":"ubuntu"}')
gate=$(jq -r '.code // empty' "$ALICE/browser-reply")
check "her browser gets past that gate ($created, no host here)" \
  test "$gate" != browser_required -a "$gate" != recent_sign_in_required -a "$created" != 401

# --- a stale sign-in is signed in again, as the console does ------------------------------
sql "UPDATE sessions SET created_at = clock_timestamp() - interval '1 hour' WHERE kind = 'web'" > /dev/null
before=$(sql "SELECT count(*) FROM sessions WHERE kind = 'web'")
expect "an hour-old session is asked to sign in again, then goes through" 204 \
  "$(e2e_browser_status "$ALICE" PATCH "$MEMBER" '{"role":"member"}')"
check "that made a new session" test "$(sql "SELECT count(*) FROM sessions WHERE kind = 'web'")" -gt "$before"

# --- the helper's refusals are real ones --------------------------------------------------
check "bob's browser is plainly refused adding a member" \
  e2e_refused_in_browser "$BOB" team add acme alice@example.test --role member
expect "bob signed in as himself" bob@example.test "$(curl -sS -b "$BOB/browser-cookies" "$E2E_SERVER/api/v1/me" | jq -r .user.email)"
expect "alice's browser is not refused an unknown thread by a gate" 404 \
  "$(e2e_browser_status "$ALICE" POST /api/v1/threads/00000000-0000-0000-0000-000000000000/tool-calls/c1/approve)"

# --- the guard the helper satisfies --------------------------------------------------------
without_csrf=$(curl -sS -o /dev/null -w '%{http_code}' -X PATCH -b "$ALICE/browser-cookies" -H "Origin: $E2E_SERVER" \
  -H 'Content-Type: application/json' --data '{"role":"member"}' "$E2E_SERVER$MEMBER")
expect "the same request without the CSRF header is refused" 403 "$without_csrf"
wrong_origin=$(curl -sS -o /dev/null -w '%{http_code}' -X PATCH -b "$ALICE/browser-cookies" -H 'Origin: https://elsewhere.example' \
  -H "X-Hearth-CSRF: $(cat "$ALICE/browser-csrf")" -H 'Content-Type: application/json' --data '{"role":"member"}' "$E2E_SERVER$MEMBER")
expect "and from another origin" 403 "$wrong_origin"

# --- the audit chain says how ---------------------------------------------------------------
check "the journal says the browser made the change" test \
  "$(sql "SELECT count(*) FROM audit_events WHERE action LIKE '%member%' AND detail->>'session' = 'web'")" -ge 1

if [ "$fails" -gt 0 ]; then
  echo "$fails check(s) failed; control log: $WORK/control.log"
  exit 1
fi
echo "all checks passed"
