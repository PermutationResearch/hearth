#!/usr/bin/env bash
# Changes and worktrees on a real machine (docs/plans/slice-threads.md piece
# 7, T-D14): a NixOS Firecracker guest with git, the whole stack, a scripted
# model. Threads change a repository; a subagent commits on its own worktree
# branch; snapshots land in the journal; an editor refreshes one; Playwright
# reads the Changes panel and removes the worktree with its two-step
# confirmation; git on the machine shows the result.
#
#   scripts/smoke-changes.sh --kernel vmlinux --nixos-rootfs-ext4 result-git [--out DIR]
#
# The image comes from images/nixos (it includes git): `nix build .#rootfs`.
# Needs what smoke-console.sh needs. Uses ports 8080 and 5556 and the smoke
# tests' throwaway pool, so never run it beside another smoke test.
set -euo pipefail

KERNEL="" EXT4="" OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --nixos-rootfs-ext4) EXT4="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    *) sed -n '2,14p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$EXT4" ] || { sed -n '2,14p' "$0"; exit 2; }
OUT="${OUT:-$HOME/hearth-console-e2e/changes-$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
CONSOLE="$(cd "$(dirname "$0")/../web/console" && pwd)"
[ -f "$HOME/.nix-profile/etc/profile.d/nix.sh" ] && . "$HOME/.nix-profile/etc/profile.d/nix.sh"

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap 'e2e_cleanup; sudo rm -rf "$WORK"' EXIT
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
check() { local what="$1"; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }

tool() { jq -nc --arg id "$1" --arg name "$2" --argjson args "$3" '{id: $id, name: $name, arguments: $args}'; }
reply() { # reply <text> [expect] [tool json ...]
  local text="$1" expect="${2:-}"; shift; [ $# -gt 0 ] && shift
  local calls="[]"
  for t in "$@"; do calls=$(jq -c --argjson t "$t" '. + [$t]' <<<"$calls"); done
  jq -nc --arg text "$text" --arg expect "$expect" --argjson calls "$calls" \
    '{text: $text, tool_calls: $calls} + (if $expect == "" then {} else {expect: $expect} end)'
}
GIT='git -c user.name=t -c user.email=t@example.test'
{
  # 1. a repository, made by a thread working in alice's home (not a repository)
  reply "" "" "$(tool c1 bash "$(jq -nc --arg c "mkdir -p /home/alice/repo && cd /home/alice/repo && git init -q -b main && printf 'hello\n' > README.md && git add . && $GIT commit -qm first && git log --oneline" '{command: $c}')")"
  reply "made the repository" "first"
  # 2. a thread in the repository changes two files
  reply "" "" "$(tool c2 bash '{"command":"printf '"'"'x\n'"'"' >> README.md && echo new > new.txt"}')"
  reply "changed two files"
  # 3. a subagent commits on its own branch and leaves a change
  reply "" "" "$(tool c3 spawn_agent '{"task":"change it on a branch","title":"brancher","worktree":true,"wait":true}')"
  reply "" "change it on a branch" "$(tool c4 bash "$(jq -nc --arg c "printf 'y\n' >> README.md && $GIT commit -qam 'add y' && printf 'z\n' >> README.md" '{command: $c}')")"
  reply "committed y, left z"
  reply "the brancher committed y" "committed y"
} | jq -s . > "$WORK/script.json"
"$TARGET/release/hearth-testmodel" --script "$WORK/script.json" --listen 127.0.0.1:9177 --record "$WORK/requests.jsonl" > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)

# The host, with the NixOS image only.
E2E_HOST_READY=1
sudo truncate -s 8G "$E2E_HPOOL_FILE"
sudo zpool create -f "$E2E_HPOOL" "$E2E_HPOOL_FILE"
sudo $E2E_HH image import nixos --os nixos --kernel "$KERNEL" --rootfs-ext4 "$EXT4" --size-gib 4 >/dev/null

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
E2E_EXTRA_CONFIG='default_model = "chat"

[[models]]
name = "chat"
kind = "openai-compatible"
base_url = "http://127.0.0.1:9177/v1"
model = "scripted"' e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host
e2e_seed_team
as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
ALICE="$WORK/alice"; BOB="$WORK/bob"
TOKEN=$(jq -r .token "$ALICE/hearth/session.json")
BOB_TOKEN=$(jq -r .token "$BOB/hearth/session.json")
api() { curl -s -H "Authorization: Bearer $TOKEN" "$@"; }
snapshot() { sql "SELECT payload FROM thread_events WHERE thread_id = '$1' AND kind = 'changes.snapshot' ORDER BY seq DESC LIMIT 1"; }
on_machine() { as "$ALICE" ssh acme/dev -- "$@"; }
diff_has() { jq -r "$1" <<<"$2" | grep -qxF -- "$3"; }        # diff_has <jq path> <json> <line>
in_worktrees() { on_machine git -C /home/alice/repo worktree list | grep -qF -- "$1"; }
not_in_worktrees() { ! in_worktrees "$1"; }

as "$ALICE" machine create acme/dev --image nixos --mem-mib 1024 > /dev/null
as "$ALICE" machine share acme/dev bob@example.test --role viewer > /dev/null

# --- 1. a thread outside any repository -------------------------------------------------------
as "$ALICE" thread new acme/dev "make a repository" --attach > "$WORK/t1.out" 2> "$WORK/t1.err"
T1=$(sed -n 's/^thread //p' "$WORK/t1.err")
check "the thread made a repository on the NixOS machine" grep -q "made the repository" "$WORK/t1.out"
check "its snapshot says alice's home is not a repository" test "$(snapshot "$T1")" = '{"repo": false}'
FIRST=$(on_machine git -C /home/alice/repo rev-parse HEAD)

# --- 2. a thread in the repository: its changes are recorded --------------------------------
as "$ALICE" thread new acme/dev "change two files" --workdir /home/alice/repo --attach > "$WORK/t2.out" 2> "$WORK/t2.err"
T2=$(sed -n 's/^thread //p' "$WORK/t2.err")
s=$(snapshot "$T2")
check "the run's snapshot is on main at the first commit" test "$(jq -r '.branch + " " + .head' <<<"$s")" = "main $FIRST"
check "it lists both files" test "$(jq -c .status <<<"$s")" = '[" M README.md","?? new.txt"]'
check "its diff has the added line" diff_has .diff "$s" "+x"
check "the snapshot was taken before the turn ended" test "$(sql "SELECT string_agg(kind, ',' ORDER BY seq) FROM thread_events WHERE thread_id = '$T2' AND seq >= (SELECT max(seq) - 2 FROM thread_events WHERE thread_id = '$T2')")" = "changes.snapshot,assistant.message,turn.completed"

# --- an editor refreshes; a viewer cannot -------------------------------------------------------
on_machine "printf 'later\n' >> /home/alice/repo/README.md"
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H "Authorization: Bearer $BOB_TOKEN" "$E2E_SERVER/api/v1/threads/$T2/changes")
check "a viewer cannot take a snapshot ($code)" test "$code" = 403
fresh=$(api -X POST "$E2E_SERVER/api/v1/threads/$T2/changes")
check "an editor's refresh sees the newer change" diff_has .payload.diff "$fresh" "+later"
check "and it is recorded as theirs" test "$(jq -r .actor_kind <<<"$fresh")" = user

# --- 3. a subagent in its own worktree ------------------------------------------------------------
as "$ALICE" thread new acme/dev "delegate the change" --workdir /home/alice/repo --attach > "$WORK/t3.out" 2> "$WORK/t3.err"
T3=$(sed -n 's/^thread //p' "$WORK/t3.err")
check "the parent read the subagent's result" grep -q "the brancher committed y" "$WORK/t3.out"
CHILD=$(sql "SELECT id FROM threads WHERE parent_thread_id = '$T3'")
trees=$(api "$E2E_SERVER/api/v1/teams/acme/machines/dev/worktrees")
BRANCH=$(jq -r '.[0].branch' <<<"$trees")
WTPATH=$(jq -r '.[0].path' <<<"$trees")
check "one worktree, on its own branch ($BRANCH)" test "$(jq length <<<"$trees")" = 1 -a "${BRANCH#hearth/agent-}" != "$BRANCH"
check "it started from the repository's commit" test "$(jq -r '.[0].base' <<<"$trees")" = "$FIRST"
check "its counts come from the latest snapshot (1 commit, 1 file)" test "$(jq -c '[.[0].commits, .[0].uncommitted]' <<<"$trees")" = "[1,1]"
c=$(snapshot "$CHILD")
check "the subagent's snapshot shows its commit" test "$(jq -r '.commits[0].subject' <<<"$c")" = "add y"
check "and its committed line" diff_has .diff "$c" "+y"
check "and its uncommitted line" diff_has .diff "$c" "+z"
check "git on the machine knows the worktree" in_worktrees "$WTPATH"

# --- the browser: read the changes, remove the worktree ------------------------------------------
# Phone first: it only reads, and the desktop pass removes the worktree.
status=0
for project in phone desktop; do
  (cd "$CONSOLE" && HEARTH_URL="$E2E_SERVER" HEARTH_E2E_PASSWORD="$E2E_PASSWORD" HEARTH_E2E_OUT="$OUT" \
    HEARTH_E2E_CHILD="$CHILD" npx playwright test e2e/changes.spec.ts --project "$project") || status=$?
done
check "Playwright: the Changes panel and the worktree removal" test "$status" = 0
check "the worktree is gone from git" not_in_worktrees "$WTPATH"
check "the branch and its commit stay" test "$(on_machine git -C /home/alice/repo log -1 --format=%s "$BRANCH")" = "add y"
check "the removal is recorded as forced" test "$(sql "SELECT forced FROM machine_worktrees WHERE thread_id = '$CHILD'")" = t
audit=$(as "$ALICE" team audit acme --limit 500)
for action in thread.changes worktree.remove; do
  check "$action is audited" grep -q " $action" <<<"$audit"
done
check "every model call has a ledger row" test "$(sql "SELECT count(*) FROM model_calls")" = "$(wc -l < "$WORK/requests.jsonl")"

as "$ALICE" machine stop acme/dev > /dev/null
as "$ALICE" machine delete acme/dev > /dev/null

echo
echo "screenshots: $(find "$OUT/screens" -name '*.png' 2>/dev/null | wc -l) in $OUT/screens"
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -30 "$WORK/control.log"; exit 1
fi
