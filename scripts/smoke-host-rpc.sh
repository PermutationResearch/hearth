#!/usr/bin/env bash
# Slice 2 step 2 smoke test: the control plane reaches a host over real SSH.
# Run as a user with sudo on a Linux host that has sshd, Postgres (a role for
# this user with CREATEDB, local socket) and /usr/local/bin/hearth-host.
#
#   scripts/smoke-host-rpc.sh [--hearth-control <path>]
#
# It enrolls this machine as a host, installs the control plane's key for root
# with the forced command `hearth-host rpc`, and checks:
#   - `host check` round-trips over SSH;
#   - the key cannot run anything but `hearth-host rpc`;
#   - a host whose key differs from the pinned one is refused;
#   - enrollment and checks are audited.
# Root's authorized_keys is restored and the scratch database dropped at exit.
set -euo pipefail

HC="${HOME}/hearth-target/release/hearth-control"
while [ $# -gt 0 ]; do
  case "$1" in
    --hearth-control) HC="$2"; shift 2 ;;
    *) sed -n '2,15p' "$0"; exit 2 ;;
  esac
done

WORK=$(mktemp -d)
DB="hearth_rpc_smoke_$$"
AK=/root/.ssh/authorized_keys
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }

cleanup() {
  if sudo test -e "$WORK/authorized_keys.orig"; then
    sudo cp "$WORK/authorized_keys.orig" "$AK"
  elif sudo test -e "$WORK/authorized_keys.absent"; then
    sudo rm -f "$AK"
  fi
  dropdb --if-exists "$DB" 2>/dev/null || true
  sudo rm -rf "$WORK"
}
trap cleanup EXIT

if sudo test -e "$AK"; then sudo cp "$AK" "$WORK/authorized_keys.orig"; else sudo touch "$WORK/authorized_keys.absent"; fi

createdb "$DB"
cat > "$WORK/control.toml" <<EOF
state_dir = "$WORK/state"
database_url = "host=/var/run/postgresql dbname=$DB"
hearth_host_bin = "/usr/local/bin/hearth-host"
rpc_timeout_secs = 60
EOF
hc() { "$HC" --config "$WORK/control.toml" "$@"; }

hc migrate
sudo cat /etc/ssh/ssh_host_ed25519_key.pub > "$WORK/host.pub"
enrolled=$(hc host enroll local --ssh root@127.0.0.1 --host-key-file "$WORK/host.pub")
echo "$enrolled" | head -1
line=$(echo "$enrolled" | tail -1)
case "$line" in
  'restrict,command="/usr/local/bin/hearth-host rpc" ssh-ed25519 '*) pass "enroll prints a restricted forced-command key line" ;;
  *) fail "unexpected authorized_keys line: $line" ;;
esac
sudo install -d -m 700 /root/.ssh
echo "$line" | sudo tee -a "$AK" >/dev/null

if out=$(hc host check local 2>&1); then
  pass "host check round-trips over SSH ($out)"
else
  fail "host check: $out"
fi

known=$(ls "$WORK"/state/hosts/*.known_hosts | head -1)
shell_try=$(ssh -i "$WORK/state/control_ed25519" -o IdentitiesOnly=yes -o UserKnownHostsFile="$known" \
  -o StrictHostKeyChecking=yes -o BatchMode=yes root@127.0.0.1 'id; echo SHELL-REACHED' </dev/null 2>&1 || true)
case "$shell_try" in
  *SHELL-REACHED*|*uid=*) fail "the control key ran a shell command: $shell_try" ;;
  *'"ok":false'*) pass "the control key only runs hearth-host rpc (got: $shell_try)" ;;
  *) fail "unexpected answer to a shell command: $shell_try" ;;
esac

ssh-keygen -q -t ed25519 -N '' -f "$WORK/impostor"
hc host enroll impostor --ssh root@127.0.0.1 --host-key-file "$WORK/impostor.pub" >/dev/null
if out=$(hc host check impostor 2>&1); then
  fail "a host with an unexpected key was accepted: $out"
else
  case "$out" in
    *"Host key verification failed"*|*"REMOTE HOST IDENTIFICATION"*) pass "a host key that differs from the pinned one is refused" ;;
    *) fail "impostor refused for another reason: $out" ;;
  esac
fi

audit=$(psql -h /var/run/postgresql -d "$DB" -tAc "SELECT action || ':' || outcome || ':' || actor_kind FROM audit_events ORDER BY id")
[ "$(echo "$audit" | grep -c '^host.enroll:ok:local_admin$')" = 2 ] && pass "both enrollments audited" || fail "audit rows: $audit"

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else echo "SMOKE FAILED: $fails check(s)"; exit 1; fi
