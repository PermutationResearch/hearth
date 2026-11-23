#!/usr/bin/env bash
# Teammates on a real machine (docs/plans/teammates.md): the whole stack, a
# real Firecracker guest, the control plane's own dispatcher on a 2-second
# tick, and a scripted model. @scribe (mode `ask`) lives on acme/dev. Alice's
# ask waits for her approval; bob's ask waits in the inbox and starts on its
# own once hers is done, told what the first one concluded. The browser reads
# the pages and asks for work; a routine fires as the teammate's work.
#
#   scripts/smoke-teammates.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs [--out DIR]
#
# Needs what smoke-console.sh needs. Shares ports 8080 and 5556 and root SSH
# enrollment, so never run it beside another smoke test.
set -euo pipefail

KERNEL="" SQUASH="" OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    *) sed -n '2,12p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,12p' "$0"; exit 2; }
OUT="${OUT:-$HOME/hearth-console-e2e/teammates-$(date +%Y%m%d-%H%M%S)}"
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
note() { jq -nc --arg c "echo $1 >> ~/notes.txt && cat ~/notes.txt" '{command: $c}'; }
BRIEF='You keep ~/notes.txt: one line per thing you are told to note.'
{
  # 1. alice's ask: a change, so in `ask` mode it waits for her approval
  reply "" "note first" "$(tool c1 bash "$(note first)")"
  reply "noted first" "exit 0"
  # 2. bob's ask, from the inbox: told what the first one concluded
  reply "" "noted first" "$(tool c2 bash "$(note second)")"
  reply "noted second" "exit 0"
  # 3. from the browser
  reply "hello from the browser ask" "from the browser"
  # 4. the routine's firing, as the teammate's work
  reply "the routine ran" "$BRIEF"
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
state_of() { as "$ALICE" thread show "$1" | jq -r .state; }
is_state() { [ "$(state_of "$1")" = "$2" ]; }
user_id() { sql "SELECT id FROM users WHERE email = '$1'"; }
# count_is <sql> <n>: read on every call, so until_true re-reads it.
count_is() { [ "$(sql "$1")" = "$2" ]; }

e2e_in_browser "$ALICE" machine create acme/dev --image ubuntu --mem-mib 1024 > /dev/null
e2e_in_browser "$ALICE" machine share acme/dev bob@example.test --role editor > /dev/null

# --- a teammate with a home ---------------------------------------------------------------------
check "@scribe was added" bash -c "XDG_CONFIG_HOME='$ALICE' '$HEARTH' teammate add acme/dev scribe --name Scribe --mode ask --brief '$BRIEF' | grep -q 'lives on dev'"
check "it is listed, idle, on dev" bash -c "XDG_CONFIG_HOME='$ALICE' '$HEARTH' teammate list acme | grep '@scribe' | grep dev | grep -q idle"
check "a second teammate cannot share its home" bash -c "! XDG_CONFIG_HOME='$ALICE' '$HEARTH' teammate add acme/dev other --brief b 2>/dev/null"

# --- two asks, one at a time -----------------------------------------------------------------------
T1=$(as "$ALICE" teammate ask acme scribe 'note first')
check "alice's ask started a thread at once ($T1)" test -n "$T1"
check "it waits for her approval (mode ask)" until_true 120 is_state "$T1" waiting_approval
check "the teammate shows it waits" test "$(as "$ALICE" teammate show acme scribe | sed -n 's/^status: *//p' | cut -d, -f1)" = waiting
check "bob's ask waits in the inbox" bash -c "XDG_CONFIG_HOME='$BOB' '$HEARTH' teammate ask acme scribe 'note second' | grep -q 'is queued'"
e2e_in_browser "$ALICE" thread approve "$T1" c1 > /dev/null
check "the first thread finished" until_true 120 is_state "$T1" idle
check "the dispatcher started bob's ask on its own" until_true 30 count_is "SELECT count(*) FROM teammate_asks WHERE state = 'started'" 2
T2=$(sql "SELECT t.id FROM threads t JOIN teammate_asks a ON a.id = t.teammate_ask_id WHERE a.message = 'note second'")
check "it acts as bob, who asked" test "$(sql "SELECT started_by FROM threads WHERE id = '$T2'")" = "$(user_id bob@example.test)"
check "it was told what the first thread concluded" bash -c "psql -h /var/run/postgresql -d '$E2E_DB' -tAc \"SELECT preamble FROM threads WHERE id = '$T2'\" | grep -q '\"note first\" (idle): noted first'"
check "it waits for an approval too" until_true 60 is_state "$T2" waiting_approval
check "even the owner cannot approve another person's thread" e2e_refused_in_browser "$ALICE" thread approve "$T2" c2
e2e_in_browser "$BOB" thread approve "$T2" c2 > /dev/null
check "the second thread finished" until_true 120 is_state "$T2" idle
# Each ask runs as the person who asked, in their own home (slice 3 K-D1 B).
check "alice's ask wrote in her home" test "$(as "$ALICE" ssh acme/dev -- cat /home/alice/notes.txt)" = first
check "bob's ask wrote in his own home, not hers" test "$(as "$BOB" ssh acme/dev -- cat /home/bob/notes.txt)" = second

# --- the browser -----------------------------------------------------------------------------------
# Phone first: it only reads; the desktop pass asks for work.
status=0
for project in phone desktop; do
  (cd "$CONSOLE" && HEARTH_URL="$E2E_SERVER" HEARTH_E2E_PASSWORD="$E2E_PASSWORD" HEARTH_E2E_OUT="$OUT" \
    HEARTH_E2E_TEAMMATES=1 npx playwright test e2e/teammates.spec.ts --project "$project") || status=$?
done
check "Playwright: the Teammates pages, an ask from the browser, its thread" test "$status" = 0
check "the browser's ask started a thread as alice" \
  test "$(sql "SELECT t.started_by FROM threads t JOIN teammate_asks a ON a.id = t.teammate_ask_id WHERE a.message LIKE 'from the browser%'")" = "$(user_id alice@example.test)"

# --- a routine as the teammate's work ------------------------------------------------------------
R=$(as "$ALICE" routine add acme/dev nightly '* * * * *' 'tidy the notes' --teammate scribe 2>/dev/null)
check "a routine names the teammate ($R)" test -n "$R"
check "it fired within a minute and a bit" until_true 80 count_is "SELECT count(*) FROM routine_firings WHERE outcome = 'started'" 1
as "$ALICE" routine pause "$R" > /dev/null
T4=$(sql "SELECT t.id FROM threads t JOIN routine_firings f ON f.id = t.routine_firing_id")
check "its thread is the teammate's work, with its brief" \
  test "$(sql "SELECT (teammate_id IS NOT NULL AND preamble LIKE '%keep ~/notes.txt%')::text FROM threads WHERE id = '$T4'")" = true
check "and it finished" until_true 120 is_state "$T4" idle
check "the routine delivered its expected final answer" \
  test "$(sql "SELECT payload->>'text' FROM thread_events WHERE thread_id = '$T4' AND kind = 'assistant.message' ORDER BY seq DESC LIMIT 1")" = "the routine ran"

# --- removal keeps the record ----------------------------------------------------------------------
as "$ALICE" teammate rm acme scribe > /dev/null
check "a removed teammate is gone from the list" bash -c "! XDG_CONFIG_HOME='$ALICE' '$HEARTH' teammate list acme | grep -q scribe"
check "its threads still say whose work they were" test "$(sql "SELECT count(*) FROM threads WHERE teammate_id IS NOT NULL")" = 4
audit=$(as "$ALICE" team audit acme --limit 500)
for action in teammate.create teammate.ask teammate.remove; do
  check "$action is audited" grep -q " $action" <<<"$audit"
done
check "every model call has a ledger row" test "$(sql "SELECT count(*) FROM model_calls")" = "$(wc -l < "$WORK/requests.jsonl")"
reply_indices=$(jq -sc 'map(.reply)' "$WORK/requests.jsonl")
expected_indices=$(jq -c '[range(0; length)]' "$WORK/script.json")
check "scripted replies are non-null and in exact order ($reply_indices)" test "$reply_indices" = "$expected_indices"
check "every model call settled successfully" test "$(sql "SELECT count(*) FROM model_calls WHERE outcome IS DISTINCT FROM 'ok' OR finished_at IS NULL")" = 0

e2e_in_browser "$ALICE" machine stop acme/dev > /dev/null
e2e_in_browser "$ALICE" machine delete acme/dev > /dev/null

echo
echo "screenshots: $(find "$OUT/screens" -name '*.png' 2>/dev/null | wc -l) in $OUT/screens"
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -30 "$WORK/control.log"; exit 1
fi
