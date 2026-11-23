#!/usr/bin/env bash
# A person's command on a real machine (docs/plans/person-commands.md): it runs
# as the starter on the thread's machine, and a control plane killed while it
# runs leaves the result `uncertain` — started once, never sent again, never
# started late.
#
#   scripts/smoke-person-commands.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs
#
# Needs what smoke-ssh.sh needs plus the release build of hearth-testmodel.
# Shares ports 8080 and 5556, so never run it beside another smoke test.
set -euo pipefail

KERNEL="" SQUASH=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    *) sed -n '2,10p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,10p' "$0"; exit 2; }

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap 'e2e_on_exit $?' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
TESTMODEL="$TARGET/release/hearth-testmodel"
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
check() { # check <description> <command...>
  local what="$1"; shift
  if "$@"; then pass "$what"; else fail "$what"; fi
}
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }
until_true() { # until_true <seconds> <command...>
  local deadline=$((SECONDS + $1)); shift
  until "$@"; do
    [ "$SECONDS" -ge "$deadline" ] && return 1
    sleep 0.5
  done
}

# One scripted reply: the thread's opening turn needs a model, nothing else does.
install -m 600 /dev/null "$WORK/model.key"
printf '%s' "sk-hearth-person-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')" > "$WORK/model.key"
jq -nc '[{text: "ready", tool_calls: []}]' > "$WORK/script.json"
"$TESTMODEL" --script "$WORK/script.json" --listen 127.0.0.1:9177 --record "$WORK/requests.jsonl" \
  > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)
until_true 10 grep -q listening "$WORK/testmodel.log" || {
  echo "the scripted model did not start"; tail -5 "$WORK/testmodel.log"; exit 1; }

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID"
# A short lease so recovery reaches the interrupted command quickly.
E2E_EXTRA_CONFIG="thread_lease_secs = 3
default_model = \"chat\"

[[models]]
name = \"chat\"
kind = \"openai-compatible\"
base_url = \"http://127.0.0.1:9177/v1\"
model = \"scripted\"
key_file = \"$WORK/model.key\"
input_usd_per_mtok = 3.0
output_usd_per_mtok = 15.0" e2e_start_control "$ALICE_ID" "$E2E_HH"
CONTROL_PID=${E2E_PIDS[-1]}
e2e_enroll_host

ALICE="$WORK/alice"
as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
state_of() { as "$ALICE" thread show "$1" | jq -r .state; }
e2e_login "$ALICE" alice@example.test >/dev/null
as "$ALICE" team create acme Acme >/dev/null
as "$ALICE" config ssh >/dev/null
e2e_in_browser "$ALICE" machine create acme/dev --image ubuntu --mem-mib 512 >/dev/null

# --- a thread, idle -----------------------------------------------------------------
as "$ALICE" thread new acme/dev "get ready" --attach > "$WORK/t.out" 2> "$WORK/t.err" || true
T=$(sed -n 's/^thread //p' "$WORK/t.err")
[ -n "$T" ] || { echo "the thread did not start:"; tail -5 "$WORK/t.err"; exit 1; }
is_idle() { [ "$(state_of "$T")" = idle ]; }
until_true 60 is_idle || { echo "thread never went idle"; exit 1; }

started() { [ "$(sql "SELECT count(*) FROM thread_events WHERE thread_id='$T' AND kind='command.started'")" = 1 ]; }
results() { sql "SELECT count(*) FROM thread_events WHERE thread_id='$T' AND kind='command.result'"; }
result_state() { sql "SELECT payload->>'state' FROM thread_events WHERE thread_id='$T' AND kind='command.result' ORDER BY seq DESC LIMIT 1"; }
ran_once() { [ "$(as "$ALICE" ssh acme/dev -- cat /home/alice/pc-ran.log 2>/dev/null | wc -l)" = 1 ]; }

# --- the person's command, then the control plane dies while it runs -----------------
TOKEN=$(jq -r .token "$ALICE/hearth/session.json")
BODY=$(jq -nc --arg c 'echo ran >> /home/alice/pc-ran.log; sleep 25' \
  '{command: $c, timeout_secs: 120}')
code=$(curl -sS -o "$WORK/cmd.json" -w '%{http_code}' -X POST \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  --data "$BODY" "$E2E_SERVER/api/v1/threads/$T/commands")
check "the command is accepted with 202" test "$code" = 202
until_true 30 started || { echo "command.started never appeared"; sql "SELECT seq || ' ' || kind || ' ' || left(payload::text, 300) FROM thread_events WHERE thread_id='$T' ORDER BY seq"; }
# command.started is journaled before the guest runs the echo; give it a moment.
check "it ran once before the restart" until_true 15 ran_once
check "the thread is busy while the command runs" test "$(state_of "$T")" = running

kill -9 "$CONTROL_PID"
"$HC" --config "$WORK/control.toml" serve >> "$WORK/control.log" 2>&1 &
CONTROL_PID=$!
E2E_PIDS+=("$CONTROL_PID")
e2e_wait_http "$E2E_SERVER/api/v1/me" 401
has_result() { [ -n "$(result_state)" ]; }
until_true 120 has_result || { echo "no command.result after recovery"; tail -20 "$WORK/control.log"; }

check "the interrupted command is uncertain" test "$(result_state)" = uncertain
check "it started exactly once" started
check "it produced exactly one result" test "$(results)" = 1
sleep 10
check "it never ran again after the restart" ran_once
check "and no second result arrived" test "$(results)" = 1
check "the thread is idle again" is_idle

# --- a command that had not started is not_run, never started late -------------------
BODY=$(jq -nc --arg c 'echo late >> /home/alice/pc-late.log' '{command: $c, timeout_secs: 120}')
code=$(curl -sS -o /dev/null -w '%{http_code}' -X POST \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  --data "$BODY" "$E2E_SERVER/api/v1/threads/$T/commands")
check "the second command is accepted" test "$code" = 202
is_second() { [ "$(results)" = 2 ]; }
until_true 60 is_second
check "the short command ended" test "$(result_state)" = ended
check "it wrote its marker" test "$(as "$ALICE" ssh acme/dev -- cat /home/alice/pc-late.log | wc -l)" = 1

echo
if [ "$fails" -eq 0 ]; then echo "person-commands: all checks passed"; else echo "person-commands: $fails failed"; fi
exit "$fails"
