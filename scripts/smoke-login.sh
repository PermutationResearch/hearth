#!/usr/bin/env bash
# Slice 2 step 3 smoke test: sign in with a real OpenID provider (Dex).
# Run as a user with a Postgres role that has CREATEDB (local socket).
#
#   scripts/smoke-login.sh [--dex <dex binary>] [--target <cargo target dir>]
#
# It starts Dex (password database, one static client) and hearth-control on
# loopback, runs `hearth login --no-browser`, and plays the browser with curl:
# it opens the printed link, fills in Dex's login form, and follows the
# redirects back through the control plane to the CLI's loopback listener.
# Then it checks the session, admin status, an API call, and logout. Nothing
# in the product has a test-only shortcut; this is the same flow a person uses.
set -euo pipefail

DEX="${HOME}/dex/bin/dex"
TARGET="${CARGO_TARGET_DIR:-$HOME/hearth-target}"
while [ $# -gt 0 ]; do
  case "$1" in
    --dex) DEX="$2"; shift 2 ;;
    --target) TARGET="$2"; shift 2 ;;
    *) sed -n '2,14p' "$0"; exit 2 ;;
  esac
done
HC="$TARGET/release/hearth-control"
HEARTH="$TARGET/release/hearth"

WORK=$(mktemp -d)
DB="hearth_login_smoke_$$"
PIDS=()
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
cleanup() {
  for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
  dropdb --if-exists "$DB" 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

wait_http() { # wait_http <url>
  for _ in $(seq 1 100); do curl -fs -o /dev/null "$1" && return 0; sleep 0.2; done
  echo "timed out waiting for $1" >&2; return 1
}

# --- Dex ----------------------------------------------------------------
PASSWORD=$(head -c 18 /dev/urandom | base64 | tr -d '/+=')
HASH=$(python3 -W ignore -c 'import crypt,sys; print(crypt.crypt(sys.argv[1], crypt.mksalt(crypt.METHOD_BLOWFISH)))' "$PASSWORD")
CLIENT_SECRET=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')
ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
cat > "$WORK/dex.yaml" <<EOF
issuer: http://127.0.0.1:5556/dex
storage:
  type: memory
web:
  http: 127.0.0.1:5556
oauth2:
  skipApprovalScreen: true
  responseTypes: ["code"]
staticClients:
  - id: hearth
    name: Hearth
    secret: $CLIENT_SECRET
    redirectURIs: ["http://127.0.0.1:8080/auth/callback"]
enablePasswordDB: true
staticPasswords:
  - email: alice@example.test
    hash: "$HASH"
    username: alice
    userID: "$ALICE_ID"
EOF
"$DEX" serve "$WORK/dex.yaml" > "$WORK/dex.log" 2>&1 &
PIDS+=($!)
wait_http http://127.0.0.1:5556/dex/.well-known/openid-configuration

# Dex's `sub` for a password-database user: base64url (no padding) of a
# protobuf {1: userID, 2: connector id "local"}.
ALICE_SUB=$(python3 - "$ALICE_ID" <<'PY'
import base64, sys
uid = sys.argv[1].encode()
msg = b"\x0a" + bytes([len(uid)]) + uid + b"\x12\x05local"
print(base64.urlsafe_b64encode(msg).decode().rstrip("="))
PY
)

# --- control plane -------------------------------------------------------
createdb "$DB"
printf '%s' "$CLIENT_SECRET" > "$WORK/client-secret"
chmod 600 "$WORK/client-secret"
cat > "$WORK/control.toml" <<EOF
state_dir = "$WORK/state"
database_url = "host=/var/run/postgresql dbname=$DB"
listen = "127.0.0.1:8080"
public_url = "http://127.0.0.1:8080"

[oidc]
issuer = "http://127.0.0.1:5556/dex"
client_id = "hearth"
client_secret_file = "$WORK/client-secret"

[[instance_admins]]
subject = "$ALICE_SUB"
EOF
"$HC" --config "$WORK/control.toml" migrate
"$HC" --config "$WORK/control.toml" serve > "$WORK/control.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 1 50); do
  code=$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:8080/api/v1/me || true)
  [ "$code" = 401 ] && break; sleep 0.2
done
[ "$code" = 401 ] && pass "the API refuses requests without a session" || fail "unauthenticated /me answered $code"

# --- hearth login, with curl as the browser --------------------------------
export XDG_CONFIG_HOME="$WORK/cli"
"$HEARTH" login --server http://127.0.0.1:8080 --no-browser > "$WORK/login.out" 2> "$WORK/login.err" &
LOGIN_PID=$!
PIDS+=("$LOGIN_PID")
for _ in $(seq 1 50); do grep -q 'http://127.0.0.1:8080/auth/login' "$WORK/login.err" && break; sleep 0.1; done
LINK=$(grep -o 'http://127.0.0.1:8080/auth/login[^ ]*' "$WORK/login.err" | head -1)

JAR="$WORK/cookies"
PAGE=$(curl -sS -L -c "$JAR" -b "$JAR" "$LINK")
ACTION=$(printf '%s' "$PAGE" | grep -o 'action="[^"]*"' | head -1 | sed 's/^action="//; s/"$//; s/&amp;/\&/g')
case "$ACTION" in
  /dex/auth/local/login*) pass "the link leads to the provider's login form" ;;
  *) fail "no Dex login form found (action=$ACTION)"; printf '%s\n' "$PAGE" | head -20 ;;
esac
FINAL=$(curl -sS -L -c "$JAR" -b "$JAR" -o "$WORK/final.txt" -w '%{url_effective}' \
  --data-urlencode "login=alice@example.test" --data-urlencode "password=$PASSWORD" \
  "http://127.0.0.1:5556$ACTION")
case "$FINAL" in
  http://127.0.0.1:*/callback\?code=*) pass "the browser ends at the CLI's loopback listener" ;;
  *) fail "browser ended at $FINAL: $(cat "$WORK/final.txt")" ;;
esac

if wait "$LOGIN_PID"; then
  pass "hearth login completed: $(cat "$WORK/login.out")"
else
  fail "hearth login failed: $(cat "$WORK/login.err")"
fi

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
TOKEN_ROWS=$(psql -h /var/run/postgresql -d "$DB" -tAc "SELECT count(*) FROM sessions WHERE revoked_at IS NOT NULL")
[ "$TOKEN_ROWS" = 1 ] && pass "the session is revoked server-side" || fail "revoked sessions: $TOKEN_ROWS"

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; echo "--- control.log"; tail -20 "$WORK/control.log"; echo "--- dex.log"; tail -20 "$WORK/dex.log"; exit 1
fi
