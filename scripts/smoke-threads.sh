#!/usr/bin/env bash
# Threads acceptance (docs/plans/slice-threads.md, "done means"): the built-in
# agent on a real Firecracker machine, through Dex, Postgres, hearth-control
# and the `hearth` CLI, with a scripted model server so every run is the same.
#
#   scripts/smoke-threads.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs
#
# Needs what smoke-ssh.sh needs plus the release build of hearth-testmodel
# (scripts/lima-dev.sh install builds everything). Shares ports 8080 and 5556
# and root SSH enrollment, so never run it beside another smoke test.
# The guest image has no git, so subagent worktrees are covered by
# crates/hearth-control/tests/subagents.rs (a real sshd and real git) instead.
set -euo pipefail

KERNEL="" SQUASH=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    *) sed -n '2,12p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,12p' "$0"; exit 2; }

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
FAULT_TAP=""
cleanup() {
  local status=$?
  if [ -n "$FAULT_TAP" ]; then
    if ! sudo ip link set dev "$FAULT_TAP" up; then
      [ "$status" != 0 ] || status=1
    fi
  fi
  e2e_on_exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
TESTMODEL="$TARGET/release/hearth-testmodel"
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
check() { # check <description> <command...>
  local what="$1"; shift
  if "$@"; then pass "$what"; else fail "$what"; fi
}
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }
call_waits() { [ "$(sql "SELECT state FROM thread_tool_calls WHERE thread_id = '$1' AND call_id = '$2'")" = pending_approval ]; }
answer_is() { [ "$(sql "SELECT payload->>'text' FROM thread_events WHERE thread_id = '$1' AND kind = 'assistant.message' ORDER BY seq DESC LIMIT 1")" = "$2" ]; }
fault_is_active() {
  sudo ip -j link show dev "$FAULT_TAP" | jq -e --argjson ifindex "$FAULT_IFINDEX" \
    '.[0].ifindex == $ifindex and (.[0].flags | index("UP") | not)' > /dev/null
}
until_true() { # until_true <seconds> <command...>
  local deadline=$((SECONDS + $1)); shift
  until "$@"; do
    [ "$SECONDS" -ge "$deadline" ] && return 1
    sleep 0.5
  done
}

# --- the scripted model: one reply per model call, in order -------------------
KEY="sk-hearth-smoke-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
install -m 600 /dev/null "$WORK/model.key"
printf '%s' "$KEY" > "$WORK/model.key"
tool() { jq -nc --arg id "$1" --arg name "$2" --argjson args "$3" '{id: $id, name: $name, arguments: $args}'; }
reply() { # reply <text> [expect] [tool json ...]
  local text="$1" expect="${2:-}"; shift; [ $# -gt 0 ] && shift
  local calls="[]"
  for t in "$@"; do calls=$(jq -c --argjson t "$t" '. + [$t]' <<<"$calls"); done
  jq -nc --arg text "$text" --arg expect "$expect" --argjson calls "$calls" \
    '{text: $text, tool_calls: $calls} + (if $expect == "" then {} else {expect: $expect} end)'
}
{
  # 1. auto: wake the machine, run, edit, read
  reply "" "" "$(tool c1 bash '{"command":"uname -s; mkdir -p /home/alice/proj && printf '"'"'version = 1\n'"'"' > /home/alice/proj/app.cfg"}')"
  reply "" "Linux" "$(tool c2 edit_file '{"path":"/home/alice/proj/app.cfg","old":"version = 1","new":"version = 2"}')"
  reply "" "" "$(tool c3 read_file '{"path":"/home/alice/proj/app.cfg"}')"
  reply "app.cfg says version 2" "version = 2"
  # 2. ask: an edit waits; approved after the machine idled; a write denied
  reply "" "" "$(tool c4 edit_file '{"path":"/home/alice/proj/app.cfg","old":"version = 2","new":"version = 3"}')"
  reply "" "edited" "$(tool c5 write_file '{"path":"/home/alice/proj/notes.txt","content":"notes\n"}')"
  reply "edited; the notes were not written" "Denied by alice@example.test"
  # 3. the control plane dies during a call
  reply "" "" "$(tool c6 bash '{"command":"echo ran >> /home/alice/runs.log; sleep 20","timeout_secs":120}')"
  reply "I will check the machine first" "result is unknown"
  # 4-5. the task graph, across two threads
  reply "" "" "$(tool c7 task_add '{"title":"build"}')" "$(tool c8 task_add '{"title":"release","blocked_by":[1]}')"
  reply "planned"
  reply "" "" "$(tool c9 task_ready '{}')" "$(tool c10 task_claim '{"id":1}')"
  reply "" "You hold task #1." "$(tool c11 task_close '{"id":1,"outcome":"done","note":"built and checked"}')" "$(tool c12 task_ready '{}')"
  reply "release is next" "#2 release"
  # 6. friction the agent does not report itself
  reply "" "" "$(tool c13 bash '{"command":"printf '"'"'a\na\n'"'"' > /home/alice/dup.txt"}')" "$(tool c14 edit_file '{"path":"/home/alice/dup.txt","old":"a","new":"b"}')"
  reply "" "" "$(tool c15 bash '{"command":"true"}')"
  reply "the machine stopped answering" "could not reach the machine"
  # 7. a token budget
  reply "a long answer" "" | jq -c '. + {usage: {input_tokens: 900, output_tokens: 100}}'
  # 8. a subagent on the real guest
  reply "" "" "$(tool c18 spawn_agent '{"task":"report the kernel release","title":"kernel","wait":true}')"
  reply "" "report the kernel release" "$(tool c19 bash '{"command":"uname -r"}')"
  reply "kernel reported" "exit 0"
  reply "the subagent reported the kernel" "kernel reported"
} | jq -s . > "$WORK/script.json"
"$TESTMODEL" --script "$WORK/script.json" --listen 127.0.0.1:9177 --record "$WORK/requests.jsonl" > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)
until_true 10 grep -q listening "$WORK/testmodel.log"

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
E2E_IDLE_SWEEP_SECS=2 E2E_EXTRA_CONFIG="thread_lease_secs = 3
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
e2e_seed_team
ALICE="$WORK/alice"; BOB="$WORK/bob"
as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
state_of() { as "$ALICE" thread show "$1" | jq -r .state; }
dump() { # what a thread did, when a wait timed out
  echo "--- thread $1: state $(state_of "$1")"
  sql "SELECT seq || ' ' || kind || ' ' || left(payload::text, 300) FROM thread_events WHERE thread_id = '$1' ORDER BY seq"
  echo "--- control log"; tail -15 "$WORK/control.log"
}
wait_state() { # wait_state <thread> <state> <seconds>; the state is read each time
  local deadline=$((SECONDS + $3))
  while [ "$(state_of "$1")" != "$2" ]; do
    if [ "$SECONDS" -ge "$deadline" ]; then
      echo "timed out waiting for thread $1 to be $2"; dump "$1"; return 1
    fi
    sleep 0.5
  done
}
wait_machine() { # wait_machine <state> <seconds>
  local deadline=$((SECONDS + $2))
  while [ "$(machine_state)" != "$1" ]; do
    if [ "$SECONDS" -ge "$deadline" ]; then echo "timed out waiting for the machine to be $1"; return 1; fi
    sleep 0.5
  done
}
machine_state() { as "$ALICE" machine show acme/dev | jq -r .state; }

e2e_in_browser "$ALICE" machine create acme/dev --image ubuntu --mem-mib 512 > /dev/null
e2e_in_browser "$ALICE" machine share acme/dev bob@example.test --role editor > /dev/null
check "a new machine is stopped" test "$(machine_state)" = stopped

# --- 1. auto: the agent wakes the machine and works in it ---------------------------------
as "$ALICE" thread new acme/dev "set up the app config" --attach > "$WORK/t1.out" 2> "$WORK/t1.err"
T1=$(sed -n 's/^thread //p' "$WORK/t1.err")
check "thread 1 answered (CLI attach printed the turn)" grep -q "app.cfg says version 2" "$WORK/t1.out"
check "the first tool call woke the machine" test "$(machine_state)" = running
check "commands and edits ran without pausing in auto" test "$(sql "SELECT count(*) FROM thread_tool_calls WHERE thread_id = '$T1' AND state = 'done'")" = 3
got=$(as "$ALICE" ssh acme/dev -- cat /home/alice/proj/app.cfg)
check "the edit is on the machine's disk ($got)" test "$got" = "version = 2"
check "each machine call had its own certificate naming it (3 calls and the run's changes snapshot)" \
  test "$(sql "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE '%thread=$T1 call=%'")" = 4

# --- 2. ask: other editors can watch; only the starter decides ---------------------------
T2=$(as "$ALICE" thread new acme/dev "bump the version" --mode ask)
wait_state "$T2" waiting_approval 30 || true
check "in ask mode the edit waits for a person" test "$(state_of "$T2")" = waiting_approval
sql "UPDATE machines SET idle_stop_minutes = 1, last_activity_at = now() - interval '10 minutes',
     state_checked_at = now() - interval '10 minutes'" > /dev/null
wait_machine stopped 30 || true
check "while the thread waits, the machine idle-stops" test "$(machine_state)" = stopped
as "$BOB" thread calls "$T2" > "$WORK/t2.calls"
check "bob sees the pending call" grep -q "c4 .*pending_approval" "$WORK/t2.calls"
check "another editor cannot approve as the starter" e2e_refused_in_browser "$BOB" thread approve "$T2" c4
e2e_in_browser "$ALICE" thread approve "$T2" c4 > /dev/null
as "$ALICE" thread attach "$T2" > "$WORK/t2.approve.out"
check "the approved edit ran and the next call waits" grep -q "waiting for a decision: hearth thread approve $T2 c5" "$WORK/t2.approve.out"
check "the approved call woke the machine" test "$(machine_state)" = running
check "another editor cannot deny as the starter" bash -c "! XDG_CONFIG_HOME='$BOB' '$HEARTH' thread deny '$T2' c5 2>/dev/null"
as "$ALICE" thread deny "$T2" c5 --attach > "$WORK/t2.deny.out"
check "a denied call is reported to the model" grep -q "the notes were not written" "$WORK/t2.deny.out"
check "the denied write did not run" bash -c "! XDG_CONFIG_HOME='$ALICE' '$HEARTH' ssh acme/dev -- test -e /home/alice/proj/notes.txt"
check "the approved edit is on disk" test "$(as "$ALICE" ssh acme/dev -- cat /home/alice/proj/app.cfg)" = "version = 3"

# --- 3. hearth-control dies during a tool call ------------------------------------------------
T3=$(as "$ALICE" thread new acme/dev "log a run")
until_true 60 bash -c "XDG_CONFIG_HOME='$ALICE' '$HEARTH' ssh acme/dev -- test -e /home/alice/runs.log 2>/dev/null" || { echo "runs.log never appeared"; dump "$T3"; }
kill -9 "$CONTROL_PID"
"$HC" --config "$WORK/control.toml" serve >> "$WORK/control.log" 2>&1 &
CONTROL_PID=$!
E2E_PIDS+=("$CONTROL_PID")
e2e_wait_http "$E2E_SERVER/api/v1/me" 401
wait_state "$T3" idle 60 || true
check "after a restart the run carried on to its answer" test "$(sql "SELECT kind FROM thread_events WHERE thread_id = '$T3' ORDER BY seq DESC LIMIT 1")" = turn.completed
check "the call cut short is uncertain" test "$(sql "SELECT state FROM thread_tool_calls WHERE thread_id = '$T3' AND call_id = 'c6'")" = uncertain
check "and was not run again" test "$(as "$ALICE" ssh acme/dev -- cat /home/alice/runs.log | wc -l)" = 1
check "the model was told the result is unknown" grep -q "result is unknown" "$WORK/requests.jsonl"

# --- reconnect: a client from seq K gets exactly the rest -------------------------------------
TOKEN=$(jq -r .token "$ALICE/hearth/session.json")
K=3
curl -sN --max-time 3 -H "Authorization: Bearer $TOKEN" "$E2E_SERVER/api/v1/threads/$T1/events?after=$K" > "$WORK/sse.txt" || true
got=$(grep '^id: ' "$WORK/sse.txt" | sed 's/^id: //' | tr '\n' ' ')
want=$(sql "SELECT string_agg(seq::text, ' ' ORDER BY seq) FROM thread_events WHERE thread_id = '$T1' AND seq > $K")
check "a client resuming after seq $K gets exactly the events it missed" test "${got% }" = "$want"
as "$ALICE" thread attach "$T1" > "$WORK/t1.attach"
check "attaching later shows the whole history over AHP" grep -q "> set up the app config" "$WORK/t1.attach"

# --- 4-5. the task graph outlives the threads ---------------------------------------------------
T4=$(as "$ALICE" thread new acme/dev "plan the work")
wait_state "$T4" idle 30 || true
T5=$(as "$ALICE" thread new acme/dev "do the ready work")
wait_state "$T5" idle 30 || true
tasks=$(curl -s -H "Authorization: Bearer $TOKEN" "$E2E_SERVER/api/v1/teams/acme/machines/dev/tasks?all=true")
check "the second thread closed #1 and #2 became ready" \
  test "$(jq -c '[.[] | {id, status, ready}]' <<<"$tasks")" = '[{"id":1,"status":"done","ready":false},{"id":2,"status":"open","ready":true}]'

# --- 6. friction becomes papercuts without the agent reporting it -------------------------------
idle_before_fault=$(as "$ALICE" machine show acme/dev | jq -r .idle_stop_minutes)
# Keep the 2-second sweeper running, but give this fixture's bounded fault
# window an ordinary owner-configured idle limit long enough for approvals.
curl -fsS -X PATCH -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  --data '{"idle_stop_minutes":60}' "$E2E_SERVER/api/v1/teams/acme/machines/dev" > /dev/null
if [ "$(machine_state)" = stopped ]; then as "$ALICE" machine start acme/dev > /dev/null; fi
T6=$(as "$ALICE" thread new acme/dev "tidy up" --mode ask)
# Ordinary approvals are a barrier: disconnect this fixture's own TAP before
# c15 attempts SSH. The guest person keeps exactly their existing permissions.
for call in c13 c14; do
  until_true 60 call_waits "$T6" "$call" || { dump "$T6"; exit 1; }
  e2e_in_browser "$ALICE" thread approve "$T6" "$call" > /dev/null
done
until_true 60 call_waits "$T6" c15 || { dump "$T6"; exit 1; }
host_name=$(as "$ALICE" machine show acme/dev | jq -r .host_machine_name)
FAULT_TAP=$(sudo $E2E_HH machine show "$host_name" | jq -er .tap)
FAULT_IFINDEX=$(sudo ip -j link show dev "$FAULT_TAP" | jq -er '.[0].ifindex')
sudo ip link set dev "$FAULT_TAP" down
fault_is_active || { fail "the selected TAP fault was lost before SSH"; exit 1; }
e2e_in_browser "$ALICE" thread approve "$T6" c15 > /dev/null
wait_state "$T6" idle 90 || fail "the disconnected thread did not finish"
check "the selected TAP stayed down with the same interface through the SSH attempt" fault_is_active
sudo ip link set dev "$FAULT_TAP" up
FAULT_TAP=""
curl -fsS -X PATCH -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  --data "{\"idle_stop_minutes\":$idle_before_fault}" "$E2E_SERVER/api/v1/teams/acme/machines/dev" > /dev/null
check "the true probe failed before it could run over SSH" test "$(sql "SELECT state FROM thread_tool_calls WHERE thread_id = '$T6' AND call_id = 'c15'")" = failed
cuts=$(curl -s -H "Authorization: Bearer $TOKEN" "$E2E_SERVER/api/v1/teams/acme/papercuts")
check "an edit that matched twice is a papercut" test "$(jq '[.[] | select(.kind == "edit_many_matches")] | length' <<<"$cuts")" = 1
check "the lost SSH connection is a papercut ($(jq -r '[.[] | select(.kind == "ssh")][0].occurrences' <<<"$cuts") seen)" \
  test "$(jq '[.[] | select(.kind == "ssh")] | length' <<<"$cuts")" = 1
check "none came from the papercut tool" test "$(jq '[.[] | select(.kind == "agent")] | length' <<<"$cuts")" = 0
e2e_in_browser "$ALICE" machine stop acme/dev > /dev/null
as "$ALICE" machine start acme/dev > /dev/null

# --- 7. a token budget stops a thread with a clear message ---------------------------------------
T7=$(as "$ALICE" thread new acme/dev "say a lot" --budget 500)
wait_state "$T7" idle 30 || true
as "$ALICE" thread send "$T7" "and more" --attach > "$WORK/t7.out" || true
check "a thread over its budget stops and says why" grep -q "stopped: the thread used its token budget" "$WORK/t7.out"
check "and makes no model call" test "$(state_of "$T7")" = waiting_budget

# --- 8. a subagent on the real machine -----------------------------------------------------------
as "$ALICE" thread new acme/dev "find the kernel" --attach > "$WORK/t8.out" 2> "$WORK/t8.err"
T8=$(sed -n 's/^thread //p' "$WORK/t8.err")
check "the parent read its subagent's result" grep -q "the subagent reported the kernel" "$WORK/t8.out"
child=$(sql "SELECT id FROM threads WHERE parent_thread_id = '$T8'")
check "the subagent ran a command on the machine" test "$(sql "SELECT state FROM thread_tool_calls WHERE thread_id = '$child' AND call_id = 'c19'")" = "done"

# --- the record ------------------------------------------------------------------------------------
calls=$(sql "SELECT count(*) FROM model_calls")
requests=$(wc -l < "$WORK/requests.jsonl")
check "every model call has a ledger row ($calls rows, $requests requests)" test "$calls" = "$requests"
check "the scripted model was used up exactly" test "$(jq length "$WORK/script.json")" = "$requests"
reply_indices=$(jq -sc 'map(.reply)' "$WORK/requests.jsonl")
expected_indices=$(jq -c '[range(0; length)]' "$WORK/script.json")
check "scripted replies are non-null and in exact order ($reply_indices)" test "$reply_indices" = "$expected_indices"
check "every model call settled successfully" test "$(sql "SELECT count(*) FROM model_calls WHERE outcome IS DISTINCT FROM 'ok' OR finished_at IS NULL")" = 0
while IFS=$'\t' read -r thread expected; do
  check "thread $thread delivered its expected final answer" answer_is "$thread" "$expected"
done <<EOF
$T1	app.cfg says version 2
$T2	edited; the notes were not written
$T3	I will check the machine first
$T4	planned
$T5	release is next
$T6	the machine stopped answering
$T7	a long answer
$T8	the subagent reported the kernel
EOF
found=0 scanned=0
for dev in $(sudo find /dev/zvol/$E2E_HPOOL -type l 2>/dev/null); do
  scanned=$((scanned + 1))
  if sudo grep -a -q -- "$KEY" "$dev"; then found=1; echo "provider key found on $dev"; fi
done
check "no provider key on any machine disk ($scanned scanned)" test "$found" = 0 -a "$scanned" -ge 1
audit=$(as "$ALICE" team audit acme --limit 500)
for action in thread.create thread.message tool.approve tool.deny machine.ssh; do
  check "$action is audited" grep -q " $action" <<<"$audit"
done

e2e_in_browser "$ALICE" machine stop acme/dev > /dev/null
e2e_in_browser "$ALICE" machine delete acme/dev > /dev/null

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -30 "$WORK/control.log"; exit 1
fi
