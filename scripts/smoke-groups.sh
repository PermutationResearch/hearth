#!/usr/bin/env bash
# Teammates, phase 2 (docs/plans/teammates.md TM-D8..TM-D10) on a real
# machine: the whole stack, a real Firecracker guest, the dispatcher's tick,
# and a scripted model. A message addressed to @reviewer hands it the work
# with the thread's context; an agent asks @reviewer through ask_teammate
# once a person allows it; notifications reach the CLI and the browser,
# including a browser notification for work finished while the page is open.
#
#   scripts/smoke-groups.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs [--out DIR]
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
OUT="${OUT:-$HOME/hearth-console-e2e/groups-$(date +%Y%m%d-%H%M%S)}"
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
# count_is <sql> <n>: read on every call, so until_true re-reads it.
count_is() { [ "$(sql "$1")" = "$2" ]; }

tool() { jq -nc --arg id "$1" --arg name "$2" --argjson args "$3" '{id: $id, name: $name, arguments: $args}'; }
reply() { # reply <text> [expect] [tool json ...]
  local text="$1" expect="${2:-}"; shift; [ $# -gt 0 ] && shift
  local calls="[]"
  for t in "$@"; do calls=$(jq -c --argjson t "$t" '. + [$t]' <<<"$calls"); done
  jq -nc --arg text "$text" --arg expect "$expect" --argjson calls "$calls" \
    '{text: $text, tool_calls: $calls} + (if $expect == "" then {} else {expect: $expect} end)'
}
{
  reply "The logs show a timeout in the refund path." "check the logs"
  # @reviewer, addressed in that thread: told its latest answer
  reply "Reviewed: the retry loop causes it." "The logs show a timeout in the refund path."
  # an agent asks @reviewer, once alice allows it
  reply "" "get a second opinion" "$(tool a1 ask_teammate '{"handle":"reviewer","message":"second opinion on the refund timeout"}')"
  reply "Second opinion: agreed, it is the retry loop." "second opinion on the refund timeout"
  reply "The reviewer agrees: the retry loop." "Second opinion: agreed"
  # from the browser (desktop pass)
  reply "Browser review done." "from the browser"
} | jq -s . > "$WORK/script.json"
"$TARGET/release/hearth-testmodel" --script "$WORK/script.json" --listen 127.0.0.1:9177 --record "$WORK/requests.jsonl" > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
E2E_EXTRA_CONFIG='routine_tick_secs = 2
default_model = "chat"

[[models]]
name = "chat"
kind = "openai-compatible"
base_url = "http://127.0.0.1:9177/v1"
model = "scripted"' e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host
e2e_seed_team
as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
ALICE="$WORK/alice"
state_of() { as "$ALICE" thread show "$1" | jq -r .state; }
is_state() { [ "$(state_of "$1")" = "$2" ]; }
requests() { wc -l < "$WORK/requests.jsonl"; }

e2e_in_browser "$ALICE" machine create acme/dev --image ubuntu --mem-mib 1024 > /dev/null
as "$ALICE" teammate add acme/dev reviewer --name Reviewer --brief 'You review what you are handed.' > /dev/null

# --- a message addressed to @reviewer -------------------------------------------------------------
T=$(as "$ALICE" thread new acme/dev 'check the logs')
check "the thread answered" until_true 60 is_state "$T" idle
as "$ALICE" thread send "$T" '@reviewer please look at this' > /dev/null
check "the reviewer took it and answered" until_true 60 count_is "SELECT count(*) FROM threads t JOIN teammate_asks a ON a.id = t.teammate_ask_id WHERE a.via = 'mention' AND t.state = 'idle' AND EXISTS (SELECT 1 FROM thread_events e WHERE e.thread_id = t.id AND e.kind = 'turn.completed')" 1
check "this thread's own agent did not run for it" test "$(requests)" = 2
check "the thread records the note and the mention" test "$(sql "SELECT string_agg(kind, ',' ORDER BY seq) FROM thread_events WHERE thread_id = '$T' AND kind IN ('user.note', 'mention.sent')")" = "user.note,mention.sent"
R=$(sql "SELECT t.id FROM threads t JOIN teammate_asks a ON a.id = t.teammate_ask_id WHERE a.via = 'mention'")
check "the reviewer was told where it came from" bash -c "psql -h /var/run/postgresql -d '$E2E_DB' -tAc \"SELECT preamble FROM threads WHERE id = '$R'\" | grep -q 'This ask came from a person in the thread \"check the logs\". Its latest answer there: The logs show a timeout'"
check "alice's inbox says the reviewer finished" bash -c "XDG_CONFIG_HOME='$ALICE' '$HEARTH' inbox | grep -q 'done *@reviewer finished'"

# --- an agent asks @reviewer --------------------------------------------------------------------
U=$(as "$ALICE" thread new acme/dev 'get a second opinion')
check "the ask waits for a person (outside)" until_true 60 is_state "$U" waiting_approval
check "alice's inbox says it waits for her" bash -c "XDG_CONFIG_HOME='$ALICE' '$HEARTH' inbox | grep -q 'approval *\"get a second opinion\" waits for your decision'"
e2e_in_browser "$ALICE" thread approve "$U" a1 > /dev/null
check "the agent got the reviewer's answer and finished" until_true 90 is_state "$U" idle
check "its tool result carries the answer" bash -c "psql -h /var/run/postgresql -d '$E2E_DB' -tAc \"SELECT payload->>'output' FROM thread_events WHERE thread_id = '$U' AND kind = 'tool.result'\" | grep -q 'Second opinion: agreed'"
check "the ask is the agent's, from that thread, as alice" test "$(sql "SELECT a.via || ' ' || (a.source_thread = '$U')::text || ' ' || u.email FROM teammate_asks a JOIN users u ON u.id = a.asked_by WHERE a.via = 'agent'")" = "agent true alice@example.test"
check "an agent's ask sends no done notification" test "$(sql "SELECT count(*) FROM notifications WHERE kind = 'done'")" = 1

# --- the browser ---------------------------------------------------------------------------------
status=0
for project in phone desktop; do
  (cd "$CONSOLE" && HEARTH_URL="$E2E_SERVER" HEARTH_E2E_PASSWORD="$E2E_PASSWORD" HEARTH_E2E_OUT="$OUT" \
    HEARTH_E2E_GROUPS=1 HEARTH_E2E_THREAD="$T" npx playwright test e2e/groups.spec.ts --project "$project") || status=$?
done
check "Playwright: the inbox, mentions in a thread, a browser notification" test "$status" = 0
check "the browser's ask was a person's" test "$(sql "SELECT count(*) FROM teammate_asks WHERE via = 'person' AND state = 'started'")" = 1

audit=$(as "$ALICE" team audit acme --limit 500)
check "teammate.ask is audited for all three asks" test "$(grep -c ' teammate.ask' <<<"$audit")" -ge 3
check "every model call has a ledger row" test "$(sql "SELECT count(*) FROM model_calls")" = "$(requests)"

e2e_in_browser "$ALICE" machine stop acme/dev > /dev/null
e2e_in_browser "$ALICE" machine delete acme/dev > /dev/null
echo
echo "screenshots: $(find "$OUT/screens" -name '*.png' 2>/dev/null | wc -l) in $OUT/screens"
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -30 "$WORK/control.log"; exit 1
fi
