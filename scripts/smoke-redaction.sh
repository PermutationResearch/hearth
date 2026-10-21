#!/usr/bin/env bash
# Historical redaction's console pages in a real browser
# (docs/plans/historical-redaction.md, slice 5): Dex, Postgres and the
# control plane with its own redaction workers on a 1-second tick, no host.
# Alice, an instance admin, creates and publishes the default profile; the
# workers run it to the end; each page passes axe and fits the desktop
# (1280, light) and phone (375, dark) widths. Bob, a member, sees no
# Redaction link and is refused the page.
#
#   scripts/smoke-redaction.sh [--out DIR]
#
# Run it in the VM after building hearth-control, hearth and the console
# (scripts/lima-dev.sh shell bash scripts/smoke-redaction.sh). Uses ports
# 8080 and 5556 and its own database, so never beside another smoke test.
set -euo pipefail

OUT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --out) OUT="$2"; shift 2 ;;
    *) sed -n '2,14p' "$0"; exit 2 ;;
  esac
done
OUT="${OUT:-$HOME/hearth-console-e2e/redaction-$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
CONSOLE="$(cd "$(dirname "$0")/../web/console" && pwd)"
[ -f "$HOME/.nix-profile/etc/profile.d/nix.sh" ] && . "$HOME/.nix-profile/etc/profile.d/nix.sh"
[ -f "$CONSOLE/dist/index.html" ] || { echo "FAIL  no console build: run npm run build in web/console" >&2; exit 1; }

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap 'e2e_cleanup; rm -rf "$WORK"' EXIT

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
E2E_EXTRA_CONFIG="console_dir = \"$CONSOLE/dist\"

[redaction]
poll_secs = 1
sweep_secs = 1" e2e_start_control "$ALICE_ID"
e2e_seed_team

status=0
for project in desktop phone; do
  (cd "$CONSOLE" && HEARTH_URL="$E2E_SERVER" HEARTH_E2E_PASSWORD="$E2E_PASSWORD" HEARTH_E2E_OUT="$OUT" \
    HEARTH_E2E_REDACTION=1 npx playwright test e2e/redaction.spec.ts --project "$project") || status=$?
done

echo
echo "screenshots: $(find "$OUT/screens" -name '*.png' 2>/dev/null | wc -l) in $OUT/screens"
if [ "$status" = 0 ]; then
  echo "REDACTION SMOKE PASSED"
else
  echo "REDACTION SMOKE FAILED (traces in $OUT/test-results; control log copied to $OUT/control.log)"
  cp "$WORK/control.log" "$OUT/control.log" 2>/dev/null || true
fi
exit "$status"
