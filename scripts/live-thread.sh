#!/usr/bin/env bash
# One live thread (docs/plans/slice-threads.md, "done means": the live run):
# a real model works on a real Firecracker machine through the whole stack,
# and the run is reported, not gated (real models are not deterministic).
#
#   scripts/live-thread.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs \
#     --base-url http://host.lima.internal:11434/v1 --model qwen2.5:7b [--key-file FILE] [--kind openai-compatible]
#     [--prices IN,OUT,CACHE_READ,CACHE_WRITE] [--budget TOKENS]
#
# With a self-hosted model (Ollama, vLLM, llama.cpp) no key is needed and the
# prices are zero. --prices (USD per million tokens) makes the ledger's cost
# real for a hosted model; --budget caps the thread (default 200000 tokens).
# Uses the smoke tests' ports and root SSH enrollment; never run beside one.
set -euo pipefail

KERNEL="" SQUASH="" BASE_URL="" MODEL="" KEY_FILE="" KIND="openai-compatible" PRICES="0,0,0,0" BUDGET=200000
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --base-url) BASE_URL="$2"; shift 2 ;;
    --model) MODEL="$2"; shift 2 ;;
    --key-file) KEY_FILE="$2"; shift 2 ;;
    --kind) KIND="$2"; shift 2 ;;
    --prices) PRICES="$2"; shift 2 ;;
    --budget) BUDGET="$2"; shift 2 ;;
    *) sed -n '2,11p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] && [ -n "$BASE_URL" ] && [ -n "$MODEL" ] || { sed -n '2,11p' "$0"; exit 2; }

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap e2e_on_exit EXIT
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
E2E_EXTRA_CONFIG="default_model = \"live\"

[[models]]
name = \"live\"
kind = \"$KIND\"
base_url = \"$BASE_URL\"
model = \"$MODEL\"
timeout_secs = 600
max_output_tokens = 2048
input_usd_per_mtok = $(cut -d, -f1 <<<"$PRICES")
output_usd_per_mtok = $(cut -d, -f2 <<<"$PRICES")
cache_read_usd_per_mtok = $(cut -d, -f3 <<<"$PRICES")
cache_write_usd_per_mtok = $(cut -d, -f4 <<<"$PRICES")
${KEY_FILE:+key_file = \"$KEY_FILE\"}" e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host
e2e_seed_team
as() { XDG_CONFIG_HOME="$WORK/alice" "$HEARTH" "$@"; }

e2e_in_browser "$WORK/alice" machine create acme/dev --image ubuntu --mem-mib 1024 > /dev/null
TASK='Write /root/fizz/fizzbuzz.py: it prints the numbers 1 to 15, one per line, but Fizz for multiples of 3, Buzz for multiples of 5 and FizzBuzz for multiples of both. Run it to check, then say what it printed.'
VERIFY='test "$(python3 /root/fizz/fizzbuzz.py | sed -n 15p)" = FizzBuzz && test "$(python3 /root/fizz/fizzbuzz.py | sed -n 3p)" = Fizz'
start=$SECONDS
as thread new acme/dev "$TASK" --verify "$VERIFY" --budget "$BUDGET" --attach > "$WORK/out.txt" 2> "$WORK/err.txt" || true
T=$(sed -n 's/^thread //p' "$WORK/err.txt")
# --attach returns when the turn ends or waits for a person; wait for the end.
for _ in $(seq 1 600); do
  state=$(as thread show "$T" | jq -r .state)
  [ "$state" = running ] || break
  sleep 1
done
elapsed=$((SECONDS - start))

echo "=== transcript (hearth thread attach) ==="
as thread attach "$T" | sed 's/^/  /'
echo
echo "=== report ==="
echo "model:            $MODEL at $BASE_URL"
echo "thread state:     $(as thread show "$T" | jq -r .state)"
echo "ended with:       $(sql "SELECT kind || ' ' || payload::text FROM thread_events WHERE thread_id = '$T' AND kind LIKE 'turn.%' ORDER BY seq DESC LIMIT 1")"
echo "wall time:        ${elapsed}s"
echo "model calls:      $(sql "SELECT count(*) || ' (' || string_agg(DISTINCT coalesce(outcome, 'open'), ', ') || ')' FROM model_calls WHERE thread_id = '$T'")"
echo "tokens:           $(sql "SELECT 'input ' || sum(input_tokens) || ', output ' || sum(output_tokens) || ', cache read ' || sum(cache_read_tokens) || ' (' || round(100.0 * sum(cache_read_tokens) / nullif(sum(input_tokens), 0), 1) || '% of input), cache write ' || coalesce(sum(cache_write_tokens), 0) FROM model_calls WHERE thread_id = '$T'")"
echo "cost:             $(sql "SELECT coalesce(sum(cost_micros), 0) FROM model_calls WHERE thread_id = '$T'") micro-dollars"
echo "per call:"
sql "SELECT '  ' || input_tokens || ' in, ' || coalesce(cache_read_tokens, 0) || ' read, ' || coalesce(cache_write_tokens, 0) || ' written, ' || output_tokens || ' out' FROM model_calls WHERE thread_id = '$T' ORDER BY id"
echo "tool calls:       $(sql "SELECT count(*) || ': ' || string_agg(tool || ' ' || state, ', ' ORDER BY reply_seq, position) FROM thread_tool_calls WHERE thread_id = '$T'")"
echo "verify:           $(sql "SELECT count(*) FILTER (WHERE kind = 'verify.failed') || ' failed, ' || count(*) FILTER (WHERE kind = 'verify.passed') || ' passed' FROM thread_events WHERE thread_id = '$T'")"
echo "on the machine:"
as ssh acme/dev -- python3 /root/fizz/fizzbuzz.py 2>&1 | sed 's/^/  /' || echo "  (no script)"
if [ -n "$KEY_FILE" ]; then
  found=0 scanned=0
  for dev in $(sudo find /dev/zvol/$E2E_HPOOL -type l 2>/dev/null); do
    scanned=$((scanned + 1))
    sudo grep -a -q -F -f "$KEY_FILE" "$dev" && found=$((found + 1))
  done
  echo "provider key:     on $found of $scanned machine disks"
fi
echo "papercuts:"
curl -s -H "Authorization: Bearer $(jq -r .token "$WORK/alice/hearth/session.json")" \
  "$E2E_SERVER/api/v1/teams/acme/papercuts" | jq -r '.[] | "  \(.kind) x\(.occurrences): \(.summary)"'
e2e_in_browser "$WORK/alice" machine stop acme/dev > /dev/null || true
e2e_in_browser "$WORK/alice" machine delete acme/dev > /dev/null || true
