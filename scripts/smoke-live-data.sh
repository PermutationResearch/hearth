#!/usr/bin/env bash
# Live telemetry acceptance against real Dex/PostgreSQL/hearth-control and
# hearth-testmodel. No provider API key or paid model endpoint is used.
#
# scripts/smoke-live-data.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs [--out DIR]
#
# Run on the dedicated receiver after installing current release binaries,
# the embedded console, node_modules and Playwright Chromium. Uses the shared
# e2e ports, throwaway ZFS pool and authorized_keys backup: serialize all smokes.
# Do not run while the account-cutover smoke or another e2e harness is active.
set -euo pipefail

KERNEL="" SQUASH="" OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    *) sed -n '2,11p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,11p' "$0"; exit 2; }
OUT="${OUT:-$HOME/hearth-console-e2e/live-data-$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
CONSOLE="$(cd "$(dirname "$0")/../web/console" && pwd)"
WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
cleanup() {
  local status=$?
  if [ "$status" != 0 ]; then
    cp "$WORK/control.log" "$OUT/control.log" 2>/dev/null || true
    cp "$WORK/testmodel.log" "$OUT/testmodel.log" 2>/dev/null || true
    cp "$WORK/compressor.log" "$OUT/compressor.log" 2>/dev/null || true
  fi
  e2e_cleanup
  sudo rm -rf "$WORK"
}
trap cleanup EXIT

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
# Seven turn replies per viewport: reported progress, then an isolated memory
# thread. Pausing the first reply exposes an actual active request estimate.
jq -n '[range(0;2) | [
  {expect:"Track the live-data acceptance",chunk_delay_ms:700,
   tool_calls:[{id:"progress",name:"todo",arguments:{phases:[{id:"proof",title:"Live data proof",tasks:[
     {id:"ledger",text:"Observe real usage accounting",state:"done"},
     {id:"cutover",text:"Run account-cutover smoke",state:"blocked",reason:"Separate release gate remains pending"}
   ]}]}}],usage:{input_tokens:120,output_tokens:20,cache_read_tokens:40,cache_write_tokens:0}},
  {expect:"Separate release gate remains pending",chunk_delay_ms:200,
   text:"Live data answer received. The checklist reports observations only; the account-cutover release gate still requires independent proof.",
   usage:{input_tokens:240,output_tokens:40,cache_read_tokens:80,cache_write_tokens:0}},
  {expect:"Prepare the memory lifecycle proof",text:"Memory proof ready."},
  {expect:"COMPACTION-SUCCESS-SOURCE",text:"Long source recorded."},
  {expect:"COMPACTION-SUCCESS-SUMMARY",text:"Installed summary used."},
  {expect:"COMPACTION-FAILURE-SOURCE",text:"Failure source recorded."},
  {expect:"[cut: the compressor kept failing]",text:"Fallback memory used."}
]] | add' > "$WORK/script.json"
"$TARGET/release/hearth-testmodel" --script "$WORK/script.json" --listen 127.0.0.1:9177 --record "$WORK/requests.jsonl" > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)
# One installed summary and ten bounded failures per viewport. Independent
# endpoints prevent compression requests from consuming turn replies.
jq -n '[range(0;2) | [
  {expect:"COMPACTION-SUCCESS-SOURCE",text:"user: COMPACTION-SUCCESS-SUMMARY",usage:{input_tokens:600,output_tokens:12}},
  (range(0;10) | {expect:"COMPACTION-FAILURE-SOURCE",error:{status:503,message:"Scripted summary unavailable"}})
]] | add' > "$WORK/compressor.json"
"$TARGET/release/hearth-testmodel" --script "$WORK/compressor.json" --listen 127.0.0.1:9178 --record "$WORK/compressor-requests.jsonl" > "$WORK/compressor.log" 2>&1 &
E2E_PIDS+=($!)
E2E_EXTRA_CONFIG='default_model = "chat"
compressor_model = "compressor"

[[models]]
name = "chat"
kind = "openai-compatible"
base_url = "http://127.0.0.1:9177/v1"
model = "scripted"

[[models]]
name = "compressor"
kind = "openai-compatible"
base_url = "http://127.0.0.1:9178/v1"
model = "scripted-compressor"' e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host
e2e_seed_team
if ! curl -fsS "$E2E_SERVER/" | grep -q '/assets/'; then
  echo "FAIL  current embedded console missing; install the current release build" >&2
  exit 1
fi
(cd "$CONSOLE" && HEARTH_URL="$E2E_SERVER" HEARTH_E2E_PASSWORD="$E2E_PASSWORD" HEARTH_E2E_OUT="$OUT" \
  HEARTH_E2E_LIVE_DATA=1 npx playwright test e2e/telemetry.spec.ts --max-failures=1)

sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }
# Includes the local /usage action and replay/reconnect: neither may call the
# model, duplicate task events or add accounting attempts.
# Exact reply indices prove neither unconsumed replies nor expectation-refused
# requests are accepted as success. Compression failures are intentional.
jq -s -e 'map(.reply) == [range(0;14)]' "$WORK/requests.jsonl" > /dev/null
jq -s -e 'map(.reply) == [range(0;22)]' "$WORK/compressor-requests.jsonl" > /dev/null
[ "$(sql 'SELECT count(*) FROM model_calls')" = 36 ]
[ "$(sql "SELECT count(*) FROM model_calls WHERE purpose = 'turn' AND outcome = 'ok'")" = 14 ]
[ "$(sql "SELECT count(*) FROM model_calls WHERE purpose = 'compress' AND outcome = 'ok'")" = 2 ]
[ "$(sql "SELECT count(*) FROM model_calls WHERE purpose = 'compress' AND outcome = 'error'")" = 20 ]
[ "$(sql "SELECT count(*) FROM model_calls WHERE outcome IS NULL")" = 0 ]
[ "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'todo.updated'")" = 2 ]
[ "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'context.request'")" = 14 ]
[ "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'context.compaction'")" = 46 ]
[ "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'context.compaction' AND payload->>'state' = 'started'")" = 22 ]
[ "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'context.compaction' AND payload->>'state' = 'installed'")" = 2 ]
[ "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'context.compaction' AND payload->>'state' = 'failed' AND length(payload->>'error') > 0")" = 20 ]
[ "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'context.compaction' AND payload->>'state' = 'fallback'")" = 2 ]
[ "$(sql "SELECT count(*) FROM threads WHERE state <> 'idle'")" = 0 ]
[ "$(sql "SELECT count(*) FROM threads WHERE workdir <> '/home/alice'")" = 0 ]
[ "$(sql "SELECT count(*) FROM threads t JOIN users u ON u.id = t.started_by WHERE u.email <> 'alice@example.test'")" = 0 ]
echo "PASS  all 14 turn and 22 compressor replies consumed; 36 settled ledger rows"
echo "PASS  14 request contexts, 2 durable task updates, 2 installed summaries and 2 fallbacks after 20 failed attempts"
echo "LIVE DATA SMOKE PASSED (screenshots and traces: $OUT)"
