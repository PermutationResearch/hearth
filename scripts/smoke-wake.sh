#!/usr/bin/env bash
# Slice 2 step 5 smoke test: SSH through the control plane's tunnel wakes a
# stopped machine, an open session keeps it running, and an idle machine is
# stopped by the sweep and woken again by the next connection, disk intact.
# Same host requirements as smoke-ssh.sh. Takes about four minutes: the
# shortest idle limit is one minute.
#
#   scripts/smoke-wake.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs
set -euo pipefail

KERNEL="" SQUASH=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    *) sed -n '2,8p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,8p' "$0"; exit 2; }

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
SESSION_PID=""
cleanup() {
  local status=$?
  if [ -n "$SESSION_PID" ]; then kill "$SESSION_PID" 2>/dev/null || true; fi
  e2e_on_exit "$status"
}
trap cleanup EXIT
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
export E2E_IDLE_SWEEP_SECS=5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID"
e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host

export XDG_CONFIG_HOME="$WORK/alice"
e2e_login "$XDG_CONFIG_HOME" alice@example.test >/dev/null
"$HEARTH" team create acme Acme >/dev/null
e2e_in_browser "$XDG_CONFIG_HOME" machine create acme/dev --image ubuntu --mem-mib 512 >/dev/null
"$HEARTH" config ssh >/dev/null
CFG="$XDG_CONFIG_HOME/hearth/ssh_config"
sq() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }
state() { "$HEARTH" machine show acme/dev | jq -r .state; }
ssh_dev() { ssh -F "$CFG" -o BatchMode=yes -o ConnectTimeout=120 dev.acme.hearth "$@"; }

# --- wake on connect -------------------------------------------------------------
[ "$(state)" = stopped ] && pass "the new machine is stopped" || fail "state $(state)"
t0=$(date +%s)
got=$(ssh_dev 'echo woke > ~/wake-marker && sync && whoami' 2>&1 || true)
[ "$got" = alice ] && pass "plain ssh to a stopped machine woke it and logged in as alice ($(( $(date +%s) - t0 ))s, nested virt)" || fail "wake: $got"
[ "$(state)" = running ] && pass "the machine is running after the connect" || fail "state $(state)"
woke=$(sq "SELECT count(*) FROM audit_events WHERE action = 'machine.start' AND detail->>'reason' = 'wake'")
[ "$woke" = 1 ] && pass "the wake is audited as a start, reason wake" || fail "wake audit rows: $woke"

# --- an open session keeps it running ------------------------------------------------
sq "UPDATE machines SET idle_stop_minutes = 1" >/dev/null
ssh_dev 'sleep 95' >/dev/null 2>&1 &
SESSION_PID=$!
sleep 80   # past the one-minute limit, with sweeps every 5 s
[ "$(state)" = running ] && pass "an open session kept it running past its idle limit" || fail "stopped while in use: $(state)"
wait "$SESSION_PID" || true
SESSION_PID=""

# --- idle stop -----------------------------------------------------------------------------
stopped=""
for _ in $(seq 1 30); do   # up to 150 s after the session closed
  [ "$(state)" = stopped ] && { stopped=yes; break; }
  sleep 5
done
[ "$stopped" = yes ] && pass "with no session for a minute, the sweep stopped it" || fail "still $(state)"
row=$(sq "SELECT actor_kind || ':' || (detail->>'reason') FROM audit_events WHERE action = 'machine.stop' ORDER BY id DESC LIMIT 1")
[ "$row" = system:idle ] && pass "the idle stop is audited as system, reason idle" || fail "stop audit: $row"

# --- wake again, disk intact ------------------------------------------------------------------
got=$(ssh_dev 'cat ~/wake-marker' 2>&1 || true)
[ "$got" = woke ] && pass "the next ssh woke it again with its disk intact" || fail "second wake: $got"

e2e_in_browser "$XDG_CONFIG_HOME" machine stop acme/dev >/dev/null
e2e_in_browser "$XDG_CONFIG_HOME" machine delete acme/dev >/dev/null

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -20 "$WORK/control.log"; exit 1
fi
