#!/usr/bin/env bash
# Console acceptance (docs/plans/console-c1.md, piece 5): Playwright drives
# Chromium through the plan's "done means" flow against a real stack: Dex,
# Postgres, hearth-control with the embedded console, and a real Firecracker
# host. Two passes, desktop (1280 px) and phone (375 px). Every page gets an
# axe scan (WCAG 2.1 A and AA), a no-sideways-scroll check and a screenshot.
# A second test drives a thread (docs/plans/slice-threads.md, piece 6): alice
# starts one in `ask` mode; bob watches, and only alice approves its command,
# with a scripted model (hearth-testmodel) answering.
#
#   scripts/smoke-console.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs [--out DIR]
#                            [-- playwright args, e.g. --project phone]
#
# Needs what smoke-ssh.sh needs, release builds with the console embedded
# (scripts/lima-dev.sh install), node_modules in web/console and Playwright's
# Chromium (npx playwright install chromium). Uses ports 8080 and 5556 and the
# smoke tests' throwaway pool, so never run it beside another smoke test.
# Screenshots land in DIR/screens/<desktop|phone>/ (default: a new directory
# under ~/hearth-console-e2e), kept whether it passes or fails.
set -euo pipefail

KERNEL="" SQUASH="" OUT=""
PW_ARGS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --) shift; PW_ARGS=("$@"); break ;;
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    *) sed -n '2,18p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,18p' "$0"; exit 2; }
OUT="${OUT:-$HOME/hearth-console-e2e/$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
CONSOLE="$(cd "$(dirname "$0")/../web/console" && pwd)"
[ -f "$HOME/.nix-profile/etc/profile.d/nix.sh" ] && . "$HOME/.nix-profile/etc/profile.d/nix.sh"

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap 'e2e_cleanup; sudo rm -rf "$WORK"' EXIT

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
# The thread test's model: per project, one command and then an answer.
one='[{"tool_calls":[{"id":"e1","name":"bash","arguments":{"command":"echo hello-from-the-agent | tee hello.txt"}}]},
      {"text":"said hello from the machine","expect":"hello-from-the-agent"}]'
jq -s 'add' <(echo "$one") <(echo "$one") > "$WORK/script.json"
"$TARGET/release/hearth-testmodel" --script "$WORK/script.json" --listen 127.0.0.1:9177 > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)
E2E_EXTRA_CONFIG='default_model = "chat"

[[models]]
name = "chat"
kind = "openai-compatible"
base_url = "http://127.0.0.1:9177/v1"
model = "scripted"' e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host
e2e_seed_team

# A binary built before the console was would serve the "not built" page.
if ! curl -fsS "$E2E_SERVER/" | grep -q '/assets/'; then
  echo "FAIL  hearth-control serves no console build; run scripts/lima-dev.sh install" >&2
  exit 1
fi

status=0
(cd "$CONSOLE" && HEARTH_URL="$E2E_SERVER" HEARTH_E2E_PASSWORD="$E2E_PASSWORD" HEARTH_E2E_OUT="$OUT" \
  npx playwright test "${PW_ARGS[@]}") || status=$?

echo
echo "screenshots: $(find "$OUT/screens" -name '*.png' 2>/dev/null | wc -l) in $OUT/screens"
if [ "$status" = 0 ]; then
  echo "CONSOLE SMOKE PASSED"
else
  echo "CONSOLE SMOKE FAILED (traces in $OUT/test-results; control log copied to $OUT/control.log)"
  cp "$WORK/control.log" "$OUT/control.log" 2>/dev/null || true
  exit 1
fi
