#!/usr/bin/env bash
# Routines on a real machine (docs/plans/slice-threads.md piece 8, T-D16):
# the whole stack, a real Firecracker guest, the control plane's own
# scheduler on a 2-second tick, and a scripted model. A routine fires on its
# minute and its thread runs a command on the machine; it is paused and run by
# hand; Playwright reads the Routines card and manages a second routine; the
# paused routine does not fire again.
#
#   scripts/smoke-routines.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs [--out DIR]
#
# Needs what smoke-console.sh needs. Shares ports 8080 and 5556 and root SSH
# enrollment, so never run it beside another smoke test. Takes
# about three minutes: it waits for real minutes.
set -euo pipefail

KERNEL="" SQUASH="" OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    *) sed -n '2,13p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,13p' "$0"; exit 2; }
OUT="${OUT:-$HOME/hearth-console-e2e/routines-$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
CONSOLE="$(cd "$(dirname "$0")/../web/console" && pwd)"

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap e2e_on_exit EXIT
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
check() { local what="$1"; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }
until_true() { # until_true <seconds> <command...>
  local deadline=$((SECONDS + $1)); shift
  until "$@"; do
    [ "$SECONDS" -ge "$deadline" ] && return 1
    sleep 0.5
  done
}

tool() { jq -nc --arg id "$1" --arg name "$2" --argjson args "$3" '{id: $id, name: $name, arguments: $args}'; }
reply() { # reply <text> [expect] [tool json ...]
  local text="$1" expect="${2:-}"; shift; [ $# -gt 0 ] && shift
  local calls="[]"
  for t in "$@"; do calls=$(jq -c --argjson t "$t" '. + [$t]' <<<"$calls"); done
  jq -nc --arg text "$text" --arg expect "$expect" --argjson calls "$calls" \
    '{text: $text, tool_calls: $calls} + (if $expect == "" then {} else {expect: $expect} end)'
}
LOG_TIME='{"command":"date -u +%s >> /home/alice/routine.log && wc -l < /home/alice/routine.log"}'
{
  # 1. the scheduled firing
  reply "" "write the time" "$(tool c1 bash "$LOG_TIME")"
  reply "logged it" "exit 0"
  # 2. run by hand
  reply "" "write the time" "$(tool c2 bash "$LOG_TIME")"
  reply "logged it again" "exit 0"
} | jq -s . > "$WORK/script.json"
"$TARGET/release/hearth-testmodel" --script "$WORK/script.json" --listen 127.0.0.1:9177 --record "$WORK/requests.jsonl" > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
E2E_EXTRA_CONFIG='routine_tick_secs = 2
routine_min_interval_secs = 60
default_model = "chat"

[[models]]
name = "chat"
kind = "openai-compatible"
base_url = "http://127.0.0.1:9177/v1"
model = "scripted"' e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host
e2e_seed_team
as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
ALICE="$WORK/alice"; BOB="$WORK/bob"
firings() { as "$ALICE" routine firings "$R"; }
started() { [ "$(sql "SELECT count(*) FROM routine_firings WHERE outcome = 'started'")" = "$1" ]; }
idle() { [ "$(sql "SELECT count(*) FROM threads WHERE state <> 'idle'")" = 0 ]; }
lines() { as "$ALICE" ssh acme/dev -- wc -l /home/alice/routine.log 2>/dev/null | awk '{print $1}'; }

e2e_in_browser "$ALICE" machine create acme/dev --image ubuntu --mem-mib 1024 > /dev/null
e2e_in_browser "$ALICE" machine share acme/dev bob@example.test --role viewer > /dev/null

# --- a routine fires on its minute --------------------------------------------------------------
# A routine asks unless a person chose auto, and that takes a browser.
R=$(e2e_in_browser "$ALICE" routine add acme/dev logger '* * * * *' 'write the time to /home/alice/routine.log' --mode auto)
check "the routine was added ($R)" test -n "$R"
check "the CLI says when it fires next" bash -c "XDG_CONFIG_HOME='$ALICE' '$HEARTH' routine list acme/dev | grep logger | grep -qE '[0-9]{4}-[0-9]{2}-[0-9]{2}'"
check "it is listed as alice's" bash -c "XDG_CONFIG_HOME='$ALICE' '$HEARTH' routine list acme/dev | grep logger | grep -q alice@example.test"
check "the scheduler fired it within a minute and a bit" until_true 80 started 1
# Paused at once, so the next minute does not fire while the first thread runs.
e2e_in_browser "$ALICE" routine pause "$R" > /dev/null
check "its thread finished its turn" until_true 120 idle
check "the command ran on the machine" test "$(lines)" = 1
T1=$(sql "SELECT t.id FROM threads t JOIN routine_firings f ON f.id = t.routine_firing_id WHERE f.manual_by IS NULL")
due=$(sql "SELECT extract(epoch FROM due_at)::bigint FROM routine_firings WHERE manual_by IS NULL")
late=$(sql "SELECT extract(epoch FROM fired_at - due_at)::int FROM routine_firings WHERE manual_by IS NULL")
check "it was due on a whole minute" test $((due % 60)) = 0
check "and fired on time (${late}s after)" test "$late" -le 10
check "the thread is titled after the routine" test "$(as "$ALICE" thread show "$T1" | jq -r .title)" = "logger · $(date -u -d "@$due" '+%Y-%m-%d %H:%M') UTC"
check "it ran as alice" test "$(as "$ALICE" thread show "$T1" | jq -r .started_by)" = "$(sql "SELECT id FROM users WHERE email = 'alice@example.test'")"

# --- paused, then run by hand ----------------------------------------------------------------------
check "a viewer cannot run it" e2e_refused_in_browser "$BOB" routine run "$R"
T2=$(e2e_in_browser "$ALICE" routine run "$R")
check "run now started a thread ($T2)" test -n "$T2"
check "and it finished" until_true 120 idle
check "the command ran again" test "$(lines)" = 2
check "the firing says who ran it" bash -c "XDG_CONFIG_HOME='$ALICE' '$HEARTH' routine firings '$R' | grep -q 'run by alice@example.test'"
check "both started threads" test "$(firings | grep -c ' started ')" = 2

# --- the browser -----------------------------------------------------------------------------------
# Phone first: it only reads; the desktop pass adds and removes a routine.
status=0
for project in phone desktop; do
  (cd "$CONSOLE" && HEARTH_URL="$E2E_SERVER" HEARTH_E2E_PASSWORD="$E2E_PASSWORD" HEARTH_E2E_OUT="$OUT" \
    HEARTH_E2E_ROUTINES=1 npx playwright test e2e/routines.spec.ts --project "$project") || status=$?
done
check "Playwright: the Routines card, its thread, and managing a routine" test "$status" = 0
check "the routine made in the browser is removed, its record kept" \
  test "$(sql "SELECT count(*) FROM routines WHERE name = 'weekly' AND removed_at IS NOT NULL")" = 1

# --- paused means paused ---------------------------------------------------------------------------
before=$(sql "SELECT count(*) FROM routine_firings")
sleep 65
check "the paused routine did not fire in the next minute" test "$(sql "SELECT count(*) FROM routine_firings")" = "$before"

as "$ALICE" routine rm "$R" > /dev/null
check "a removed routine is gone from the list" bash -c "! XDG_CONFIG_HOME='$ALICE' '$HEARTH' routine list acme/dev | grep -q logger"
check "its firings stay" test "$(firings | grep -c ' started ')" = 2
audit=$(as "$ALICE" team audit acme --limit 500)
for action in routine.create routine.update routine.run routine.remove; do
  check "$action is audited" grep -q " $action" <<<"$audit"
done
check "every model call has a ledger row" test "$(sql "SELECT count(*) FROM model_calls")" = "$(wc -l < "$WORK/requests.jsonl")"

e2e_in_browser "$ALICE" machine stop acme/dev > /dev/null
e2e_in_browser "$ALICE" machine delete acme/dev > /dev/null

echo
echo "screenshots: $(find "$OUT/screens" -name '*.png' 2>/dev/null | wc -l) in $OUT/screens"
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -30 "$WORK/control.log"; exit 1
fi
