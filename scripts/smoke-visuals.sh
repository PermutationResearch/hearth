#!/usr/bin/env bash
# Pictures in replies (docs/plans/slice-threads.md T-D17) and pages agents
# show (docs/plans/console-c2-chat.md C2-D3), in a real browser against the
# whole stack: a scripted model streams a reply with an ```svg block slowly,
# then a Mermaid diagram, and Playwright watches each being drawn while the
# reply streams, then checks the finished one; then the model calls
# html_render. The page is drawn once by the renderer
# (docs/plans/html-render-static-snapshots.md), in a unit with no network,
# and the reader sees a still snapshot with no script, in the scheme and at
# the width that fit. At phone and desktop widths.
#
#   scripts/smoke-visuals.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs \
#     --chromium-root DIR [--chromium-sandbox default|apparmor|off] [--out DIR]
#
# --chromium-root holds usr/lib/chromium/chromium-headless-shell and the
# libraries and fonts it needs under usr/ (Debian's chromium-headless-shell
# unpacked, as tests/render-egress/proof.sh uses). The renderer is the
# committed deploy/systemd units, installed as runtime units under /run and
# removed on exit, running $TARGET/release/hearth-render-page. Chromium's own
# sandbox: `default` leaves it to the distribution, `apparmor` loads for
# this run a profile granting it user namespaces (Ubuntu 24.04 and later),
# `off` passes --no-sandbox.
#
# HEARTH_E2E_RENDER_BASE (default /run) is where the renderer's root is
# copied for the run.
#
# Needs what smoke-console.sh needs, and systemd. Shares ports 8080 and 5556
# and root SSH enrollment, so never run it beside another smoke test.
set -euo pipefail

KERNEL="" SQUASH="" OUT="" CHROMIUM_ROOT="" CHROMIUM_SANDBOX=default
usage() { sed -n '2,27p' "$0"; exit 2; }
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --chromium-root) CHROMIUM_ROOT="$2"; shift 2 ;;
    --chromium-sandbox) CHROMIUM_SANDBOX="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    *) usage ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] && [ -n "$CHROMIUM_ROOT" ] || usage
case "$CHROMIUM_SANDBOX" in default|apparmor|off) ;; *) usage ;; esac
[ -x "$CHROMIUM_ROOT/usr/lib/chromium/chromium-headless-shell" ] ||
  { echo "no chromium-headless-shell under $CHROMIUM_ROOT" >&2; exit 2; }
CHROMIUM_ROOT="$(cd "$CHROMIUM_ROOT" && pwd)"
OUT="${OUT:-$HOME/hearth-console-e2e/visuals-$(date +%Y%m%d-%H%M%S)}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
CONSOLE="$(cd "$(dirname "$0")/../web/console" && pwd)"

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
REPO="$(cd "$(dirname "$0")/.." && pwd)"
[ -x "$TARGET/release/hearth-render-page" ] ||
  { echo "build hearth-render-page first: $TARGET/release/hearth-render-page" >&2; exit 2; }

# The renderer, as committed in deploy/systemd, under its own names and
# socket. The control plane here runs as this user, so the socket's group is
# this user's.
# The renderer's root (Chromium and its libraries, ~600 MB) lives under
# /run by default; HEARTH_E2E_RENDER_BASE puts it on a disk instead when
# /run is a small tmpfs (a 4 GiB VM gets a ~390 MB /run). Root-owned.
RENDER_RUN=${HEARTH_E2E_RENDER_BASE:-/run}/hearth-render-e2e-$$
RENDER_SOCKET_UNIT=/run/systemd/system/hearth-render-e2e-$$.socket
RENDER_SERVICE_UNIT=/run/systemd/system/hearth-render-e2e-$$@.service
RENDER_PROFILE=""
render_start() {
  local lib="$RENDER_RUN/root/usr/lib/aarch64-linux-gnu"
  sudo mkdir -p "$RENDER_RUN/root"
  sudo cp -a "$CHROMIUM_ROOT/." "$RENDER_RUN/root/"
  sudo install -m 755 "$TARGET/release/hearth-render-page" "$RENDER_RUN/hearth-render-page"
  printf '<?xml version="1.0"?>\n<fontconfig><dir>%s/root/usr/share/fonts</dir><cachedir>/tmp/fontconfig</cachedir></fontconfig>\n' \
    "$RENDER_RUN" | sudo tee "$RENDER_RUN/fonts.conf" > /dev/null
  sed -e "s|^ListenStream=.*|ListenStream=$RENDER_RUN/render.sock|" \
      -e "s|^SocketGroup=.*|SocketGroup=$(id -gn)|" \
      "$REPO/deploy/systemd/hearth-render.socket" | sudo tee "$RENDER_SOCKET_UNIT" > /dev/null
  sed -e "s|^ExecStart=.*|ExecStart=$RENDER_RUN/hearth-render-page|" \
      -e "s|^Environment=HEARTH_RENDER_CHROMIUM=.*|Environment=HEARTH_RENDER_CHROMIUM=$RENDER_RUN/root/usr/lib/chromium/chromium-headless-shell\nEnvironment=LD_LIBRARY_PATH=$lib:$lib/pulseaudio\nEnvironment=FONTCONFIG_FILE=$RENDER_RUN/fonts.conf|" \
      "$REPO/deploy/systemd/hearth-render@.service" | sudo tee "$RENDER_SERVICE_UNIT" > /dev/null
  if [ "$CHROMIUM_SANDBOX" = off ]; then
    sudo sed -i "s|^Environment=FONTCONFIG_FILE=.*|&\nEnvironment=HEARTH_RENDER_NO_SANDBOX=1|" "$RENDER_SERVICE_UNIT"
  fi
  if [ "$CHROMIUM_SANDBOX" = apparmor ]; then
    RENDER_PROFILE=$RENDER_RUN/apparmor-chromium
    printf 'abi <abi/4.0>,\ninclude <tunables/global>\nprofile hearth-render-e2e-chromium %s flags=(unconfined) {\n  userns,\n}\n' \
      "$RENDER_RUN/root/usr/lib/chromium/chromium-headless-shell" | sudo tee "$RENDER_PROFILE" > /dev/null
    sudo apparmor_parser -r "$RENDER_PROFILE"
  fi
  sudo systemctl daemon-reload
  sudo systemctl start "hearth-render-e2e-$$.socket"
}
render_stop() {
  sudo systemctl stop "hearth-render-e2e-$$.socket" 2>/dev/null || true
  sudo rm -f "$RENDER_SOCKET_UNIT" "$RENDER_SERVICE_UNIT"
  sudo systemctl daemon-reload || true
  sudo systemctl reset-failed "hearth-render-e2e-$$@*" 2>/dev/null || true
  if [ -n "$RENDER_PROFILE" ]; then sudo apparmor_parser -R "$RENDER_PROFILE" || true; fi
  sudo rm -rf -- "$RENDER_RUN"
}
trap 'status=$?; render_stop; e2e_on_exit "$status"' EXIT
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
check() { local what="$1"; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }

SVG='<svg viewBox="0 0 240 140" xmlns="http://www.w3.org/2000/svg" font-family="sans-serif" font-size="10">
  <title>Build time by day</title>
  <line x1="30" y1="120" x2="230" y2="120" stroke="#333"/>
  <g fill="#3b82f6">
    <rect x="40" y="70" width="24" height="50"/>
    <rect x="80" y="40" width="24" height="80"/>
    <rect x="120" y="55" width="24" height="65"/>
    <rect x="160" y="25" width="24" height="95"/>
    <rect x="200" y="85" width="24" height="35"/>
  </g>
  <g fill="#333" text-anchor="middle">
    <text x="52" y="134">Mon</text><text x="92" y="134">Tue</text><text x="132" y="134">Wed</text>
    <text x="172" y="134">Thu</text><text x="212" y="134">Fri</text>
  </g>
</svg>'
TEXT="Here is the build time per day:
\`\`\`svg
$SVG
\`\`\`
Thursday is the slow one."
FLOW="The release path:
\`\`\`mermaid
flowchart LR
  A[Build] --> B{Tests pass?}
  B -->|yes| C[Stage]
  C --> D[Canary]
  D --> E[Ship]
  B -->|no| F[Fix]
  F --> A
\`\`\`
Canary catches the rest."
# A page an agent shows: d3 (inlined by Hearth) draws the bars when the page
# is drawn; the page tries to call out from the renderer, and links back to
# Hearth.
PAGE='<!doctype html><html lang="en"><head><title>Build times</title>
<style>h1{font-size:15px;margin:0 0 8px} p{color:var(--muted-foreground)}</style>
</head><body><h1>Build time by day</h1><svg id="chart" width="100%" height="160"></svg>
<p><a id="out" href="http://127.0.0.1:8080/">Open Hearth</a></p>
<p id="net">checking</p>
<script src="hearth:d3"></script>
<script>
var days=[["Mon",50],["Tue",80],["Wed",65],["Thu",95],["Fri",35]];
var svg=d3.select("#chart"), w=svg.node().getBoundingClientRect().width||600;
var x=d3.scaleLinear().domain([0,100]).range([0,w-60]);
var g=svg.selectAll("g").data(days).enter().append("g").attr("transform",function(d,i){return "translate(40,"+(i*30)+")";});
g.append("rect").attr("class","bar").attr("height",20).attr("width",function(d){return x(d[1]);}).style("fill","var(--chart-1)");
g.append("text").attr("x",-6).attr("y",14).attr("text-anchor","end").style("fill","var(--muted-foreground)").style("font-size","12px").text(function(d){return d[0];});
fetch("http://127.0.0.1:8080/api/v1/probe-from-render").then(function(){document.getElementById("net").textContent="reached";},function(){document.getElementById("net").textContent="blocked";});
</script></body></html>'
# A reply that compares numbers in a table (the C2-D7 screenshot).
TABLE='In CI mode the cache saved a third of the wall time.

|  | 0.7.0 cold | 0.7.1 warm |
|---|---|---|
| Wall time | 7m 48s | 5m 14s |
| CPU time (user) | 10,176s | 5,131s |
| Build units | 935 | 40 |
| Avg threads busy (of 40) | 22.6 | 16.8 |
| Peak memory (one process) | 8.9 GB | 9.1 GB |
| tern binary | 809 MB | 810 MB |'
# Per browser pass (phone, then desktop), two slow replies: 16 characters
# every 120 ms (SVG) and 250 ms (Mermaid); then html_render and the reply
# after it; then a reply with a numeric table.
jq -n --arg t "$TEXT" --arg f "$FLOW" --arg page "$PAGE" --arg table "$TABLE" '[range(2) | (
  {text: $t, tool_calls: [], chunk_delay_ms: 120, expect: "draw the build times"},
  {text: $f, tool_calls: [], chunk_delay_ms: 250, expect: "draw the release path"},
  {tool_calls: [{id: "r1", name: "html_render", arguments: {title: "Build times", html: $page}}],
   expect: "chart the build times"},
  {text: "Thursday is the slow one.", tool_calls: [], expect: "mention or describe the page"},
  {text: $table, tool_calls: [], expect: "compare the builds"})]' > "$WORK/script.json"
"$TARGET/release/hearth-testmodel" --script "$WORK/script.json" --listen 127.0.0.1:9177 --record "$WORK/requests.jsonl" > "$WORK/testmodel.log" 2>&1 &
E2E_PIDS+=($!)

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
render_start
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
E2E_EXTRA_CONFIG='default_model = "chat"

[[models]]
name = "chat"
kind = "openai-compatible"
base_url = "http://127.0.0.1:9177/v1"
model = "scripted"

[render]
socket = "'"$RENDER_RUN"'/render.sock"' e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host
e2e_seed_team
as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
e2e_in_browser "$WORK/alice" machine create acme/dev --image ubuntu --mem-mib 1024 > /dev/null

# Playwright drives the same staged Chromium, so the host needs no
# Playwright browser download.
chromium_lib="$CHROMIUM_ROOT/usr/lib/aarch64-linux-gnu"
status=0
for project in phone desktop; do
  (cd "$CONSOLE" && HEARTH_URL="$E2E_SERVER" HEARTH_E2E_PASSWORD="$E2E_PASSWORD" HEARTH_E2E_OUT="$OUT" \
    HEARTH_E2E_CHROME="$CHROMIUM_ROOT/usr/lib/chromium/chromium-headless-shell" \
    LD_LIBRARY_PATH="$chromium_lib:$chromium_lib/pulseaudio" \
    HEARTH_E2E_VISUALS=1 npx playwright test e2e/visuals.spec.ts --project "$project") || status=$?
done
check "Playwright: a picture drawn while the reply streams, then finished" test "$status" = 0
check "the system prompt tells the model it can draw" grep -q 'in a ```mermaid block' "$WORK/requests.jsonl"
check "the SVG replies were stored whole" test "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'assistant.message' AND payload->>'text' LIKE '%</svg>%'")" = 2
check "the diagram replies were stored whole" test "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'assistant.message' AND payload->>'text' LIKE '%F --> A%'")" = 2
check "the model was offered html_render" grep -q '"name":"html_render"' "$WORK/requests.jsonl"
check "both pages were stored with their threads" test "$(sql "SELECT count(*) FROM thread_renders")" = 2
check "each was drawn light and dark at both widths" test "$(sql "SELECT count(*) FROM thread_render_snapshots")" = 8
check "each was shown in its thread's journal, as a still page" test "$(sql "SELECT count(*) FROM thread_events WHERE kind = 'render.shown' AND payload->>'static' = 'true'")" = 2
check "no snapshot kept a script" test "$(sql "SELECT count(*) FROM thread_render_snapshots WHERE html ILIKE '%<script%'")" = 0
check "d3 drew the bars when the page was drawn" test "$(sql "SELECT count(*) FROM thread_render_snapshots WHERE html LIKE '%class=\"bar\"%'")" = 8
check "the page could not reach the network from the renderer" test "$(sql "SELECT count(*) FROM thread_render_snapshots WHERE html LIKE '%id=\"net\">blocked<%'")" = 8
check "the system prompt says tables are charted" grep -q 'A Markdown table of numbers is charted' "$WORK/requests.jsonl"

e2e_in_browser "$WORK/alice" machine stop acme/dev > /dev/null
e2e_in_browser "$WORK/alice" machine delete acme/dev > /dev/null
echo
echo "screenshots: $(find "$OUT/screens" -name '*.png' 2>/dev/null | wc -l) in $OUT/screens"
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -30 "$WORK/control.log"; exit 1
fi
