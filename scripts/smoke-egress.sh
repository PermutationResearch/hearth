#!/usr/bin/env bash
# Guest egress acceptance (docs/plans/guest-egress.md): a real control plane,
# real sign-in, real machines through the API, a real proxy and real firewall
# rules, reaching the real internet. Nothing else proves slice 1: the gate runs on
# a fake host and evaluates the NixOS modules without booting anything.
#
# Run as a user with sudo on a Linux host with KVM, ZFS, firecracker,
# /usr/local/bin/hearth-host, Postgres (CREATEDB role for this user), Dex, the
# release builds of hearth-control, hearth and hearth-egress, and internet access.
#
#   scripts/smoke-egress.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs \
#     --nixos-kernel result-1 --nixos-rootfs-ext4 result [--installed-unit]
#   scripts/smoke-egress.sh --preflight ...      check prerequisites, change nothing
#
# A test host only. hearth-egress's paths are fixed, so this needs the whole host's
# /etc/hearth/egress.toml, /var/lib/hearth-egress and /run/hearth/egress.sock, and
# refuses to start if they exist. It removes what it created. --installed-unit uses
# a NixOS host's own `hearth-egress` unit and config instead, restarting the unit;
# that is the only mode that exercises the module's firewall rules. Its `allow`
# must hold the names in ALLOW below.
#
# Every check prints PASS, FAIL or SKIP, with SKIP saying what was not proved.
set -uo pipefail

KERNEL="" SQUASH="" NIX_KERNEL="" NIX_EXT4="" PREFLIGHT=0 INSTALLED=0
usage() { sed -n '2,22p' "$0"; exit 2; }
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="${2:-}"; shift 2 ;;
    --rootfs-squashfs) SQUASH="${2:-}"; shift 2 ;;
    --nixos-kernel) NIX_KERNEL="${2:-}"; shift 2 ;;
    --nixos-rootfs-ext4) NIX_EXT4="${2:-}"; shift 2 ;;
    --installed-unit) INSTALLED=1; shift ;;
    --preflight) PREFLIGHT=1; shift ;;
    *) usage ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] && [ -n "$NIX_KERNEL" ] && [ -n "$NIX_EXT4" ] || usage

HERE="$(cd "$(dirname "$0")" && pwd)"
CONFIG=/etc/hearth/egress.toml STATE=/var/lib/hearth-egress SOCKET=/run/hearth/egress.sock
EGRESS_BIN="${HEARTH_EGRESS_BIN:-${CARGO_TARGET_DIR:-$HOME/hearth-target}/release/hearth-egress}"
# Reachable names, and two that resolve or are private, so the guard is what refuses.
ALLOW=(crates.io static.crates.io index.crates.io registry.npmjs.org pypi.org
  files.pythonhosted.org github.com codeload.github.com objects.githubusercontent.com
  cache.nixos.org localhost 127.0.0.1 169.254.169.254)

preflight() {
  local missing=0 tool
  for tool in curl jq psql createdb dropdb nft ip ss zpool ssh-keygen sudo python3 base64; do
    command -v "$tool" >/dev/null 2>&1 || { echo "missing command: $tool"; missing=1; }
  done
  for tool in "$KERNEL" "$SQUASH" "$NIX_KERNEL" "$NIX_EXT4"; do
    [ -e "$tool" ] || { echo "missing file: $tool"; missing=1; }
  done
  [ -e /dev/kvm ] || { echo "missing /dev/kvm"; missing=1; }
  if [ "$INSTALLED" = 1 ]; then
    systemctl cat hearth-egress >/dev/null 2>&1 || { echo "--installed-unit: no hearth-egress unit"; missing=1; }
    local name
    for name in "${ALLOW[@]}"; do
      sudo -n grep -qF "\"$name\"" "$CONFIG" 2>/dev/null || { echo "--installed-unit: $CONFIG must allow \"$name\""; missing=1; }
    done
  else
    [ -x "$EGRESS_BIN" ] || { echo "missing hearth-egress: $EGRESS_BIN (or set HEARTH_EGRESS_BIN)"; missing=1; }
    local path
    for path in "$CONFIG" "$STATE" "$SOCKET"; do
      sudo -n test -e "$path" 2>/dev/null && { echo "refusing: $path exists; this needs a host without egress, or --installed-unit"; missing=1; }
    done
  fi
  return "$missing"
}
if [ "$PREFLIGHT" = 1 ]; then
  if preflight; then echo "preflight passed"; exit 0; else echo "preflight failed"; exit 2; fi
fi
preflight || exit 2

WORK=$(mktemp -d)
# Rows arrive with the usage sample; a short interval keeps the waits short.
export E2E_EXTRA_CONFIG="usage_sample_secs = 5"
# shellcheck source=lib/e2e.sh
source "$HERE/lib/e2e.sh"

fails=0 skips=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
skip() { echo "SKIP  $*"; skips=$((skips + 1)); }
expect() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1: expected [$2], got [$3]"; fi; }
starts() { case "$3" in "$2"*) pass "$1" ;; *) fail "$1: expected [$2...], got [$3]" ;; esac; }

EGRESS_STARTED=0 CONFIG_CREATED=0 STATE_CREATED=0
egress_start() {
  if [ "$INSTALLED" = 1 ]; then
    sudo systemctl start hearth-egress
  else
    # shellcheck disable=SC2024 # the log belongs to this user, not root.
    sudo -n sh -c "echo \$\$ > '$WORK/egress.pid'; exec '$EGRESS_BIN' '$CONFIG'" >> "$WORK/egress.log" 2>&1 &
    STATE_CREATED=1
  fi
  EGRESS_STARTED=1
  local _
  for _ in $(seq 1 50); do sudo test -S "$SOCKET" && return 0; sleep 0.2; done
  echo "hearth-egress did not open $SOCKET" >&2
  return 1
}
egress_stop() {
  if [ "$INSTALLED" = 1 ]; then
    sudo systemctl stop hearth-egress
  elif [ -s "$WORK/egress.pid" ]; then
    sudo kill "$(cat "$WORK/egress.pid")" 2>/dev/null
    sleep 1
  fi
  EGRESS_STARTED=0
}
on_exit() {
  local status=$?
  [ "$EGRESS_STARTED" = 1 ] && [ "$INSTALLED" = 0 ] && egress_stop
  if [ "$INSTALLED" = 1 ]; then
    sudo systemctl start hearth-egress 2>/dev/null
  else
    # Only what this run created; the preflight refused to start if any existed.
    [ "$CONFIG_CREATED" = 1 ] && sudo rm -f "$CONFIG"
    [ "$STATE_CREATED" = 1 ] && sudo rm -rf "$STATE" "$SOCKET"
  fi
  e2e_on_exit "$status"
}
trap on_exit EXIT

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host
# shellcheck disable=SC2086 # E2E_HH is a command and its arguments.
sudo $E2E_HH image import nixos --os nixos --kernel "$NIX_KERNEL" --rootfs-ext4 "$NIX_EXT4" --size-gib 4 > /dev/null

ALICE="$WORK/alice"; BOB="$WORK/bob"
as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
e2e_login "$ALICE" alice@example.test > /dev/null
e2e_login "$BOB" bob@example.test > /dev/null
as "$ALICE" team create acme Acme > /dev/null
e2e_in_browser "$ALICE" team add acme bob@example.test --role member > /dev/null
ALICE_TOKEN=$(jq -r .token "$ALICE/hearth/session.json")
BOB_TOKEN=$(jq -r .token "$BOB/hearth/session.json")

api_status() { # api_status <token> <method> <path> [json]
  curl -s -o /dev/null -w '%{http_code}' -X "$2" -H "Authorization: Bearer $1" \
    -H 'Content-Type: application/json' ${4:+-d "$4"} "$E2E_SERVER$3"
}
api_body() { # api_body <token> <method> <path> [json]
  curl -s -X "$2" -H "Authorization: Bearer $1" -H 'Content-Type: application/json' \
    ${4:+-d "$4"} "$E2E_SERVER$3"
}
sql() { psql -h /var/run/postgresql -d "$E2E_DB" -tAc "$1"; }
wait_sql() { # wait_sql <query> <expected>: true once the query answers it, up to 60 s
  local _
  for _ in $(seq 1 60); do [ "$(sql "$1")" = "$2" ] && return 0; sleep 1; done
  return 1
}
# shellcheck disable=SC2086
host_field() { sudo $E2E_HH machine show "$1" | jq -r "$2"; }
machine() { # machine <name>: created and started; prints its name on the host
  e2e_in_browser "$ALICE" machine create "acme/$1" --image nixos --mem-mib 1024 | jq -r .host_machine_name
  as "$ALICE" machine start "acme/$1" > /dev/null
}
guest() { local m="$1"; shift; as "$ALICE" ssh "acme/$m" -- "$@" 2>/dev/null; }
install_probe() {
  guest "$1" "printf %s '$(base64 -w0 < "$HERE/lib/egress-probe.py")' | base64 -d > ~/egress-probe.py"
}
# shellcheck disable=SC2088 # the guest's shell expands this, not this one.
probe() { local m="$1"; shift; guest "$m" python3 '~/egress-probe.py' "$@"; }
forward_off() { expect "$1" 0 "$(sysctl -n net.ipv4.ip_forward)"; }
tap_rules() { sudo nft list table inet "hearth_hth$1" 2>/dev/null; }

echo "== a host without egress is as it was (E-9)"
forward_off "IP forwarding is off before anything starts"
if [ "$INSTALLED" = 1 ]; then
  skip "no-config behaviour: --installed-unit has a config by definition"
else
  PLAIN=$(machine plain)
  install_probe plain
  slot=$(host_field "$PLAIN" .slot)
  case "$(tap_rules "$slot")" in
    *dport*) fail "a TAP opened a port with no egress config" ;;
    "") fail "no TAP filter found for slot $slot" ;;
    *) pass "the TAP's filter opens no port" ;;
  esac
  ss -ltnu | grep -q ':3128\b' && fail "something listens on 3128" || pass "no proxy listener"
  expect "the guest has no default route" "" "$(guest plain ip route show default)"
  expect "the guest has no proxy file" absent "$(guest plain 'test -e /run/hearth/egress.env && echo present || echo absent')"
  expect "agent commands get no proxy" "" "$(guest plain 'printenv https_proxy')"
  case "$(guest plain cat /proc/cmdline)" in
    *hearth.egress*) fail "the kernel command line names egress" ;;
    *) pass "the kernel command line does not name egress" ;;
  esac
  starts "reaching out fails at once, not after a timeout" unreachable "$(probe plain tcp 1.1.1.1 443)"
  e2e_in_browser "$ALICE" machine stop acme/plain > /dev/null
  e2e_in_browser "$ALICE" machine delete acme/plain > /dev/null
fi

echo "== turned on"
if [ "$INSTALLED" = 0 ]; then
  sudo mkdir -p "$(dirname "$CONFIG")"
  allow=$(printf '"%s",' "${ALLOW[@]}")
  printf '[egress]\nallow = [%s]\n' "${allow%,}" | sudo tee "$CONFIG" > /dev/null
  sudo chmod 600 "$CONFIG"
  CONFIG_CREATED=1
else
  sudo systemctl stop hearth-egress
fi
egress_start || { fail "hearth-egress did not start"; tail -20 "$WORK/egress.log" 2>/dev/null; exit 1; }
DEV=$(machine dev)
OTHER=$(machine other)
install_probe dev
install_probe other
DEV_ID=$(as "$ALICE" machine show acme/dev | jq -r .id)
slot=$(host_field "$DEV" .slot)
DEV_HOST_IP=$(host_field "$DEV" .host_ip)
OTHER_HOST_IP=$(host_field "$OTHER" .host_ip)
forward_off "IP forwarding is still off with machines running"

rules=$(tap_rules "$slot")
for flow in "tcp dport 3128" "udp dport 53" "tcp dport 53"; do
  case "$rules" in
    *"ip saddr $(host_field "$DEV" .guest_ip) ip daddr $DEV_HOST_IP $flow accept"*) pass "the TAP allows only its guest to its host: $flow" ;;
    *) fail "no scoped rule for $flow" ;;
  esac
done
ss -ltn | grep -q "$DEV_HOST_IP:3128" && pass "the proxy listens on this machine's address" || fail "no proxy listener on $DEV_HOST_IP"
ss -lun | grep -q "$DEV_HOST_IP:53" && pass "the resolver listens over UDP" || fail "no UDP resolver on $DEV_HOST_IP"
ss -ltn | grep -q "$DEV_HOST_IP:53" && pass "the resolver listens over TCP" || fail "no TCP resolver on $DEV_HOST_IP"
if sudo nft list ruleset 2>/dev/null | grep -q nixos-fw || sudo iptables -S nixos-fw >/dev/null 2>&1; then
  echo "note  a NixOS firewall is active, so the checks below exercise it"
else
  skip "the NixOS firewall rules: this host has no NixOS firewall in the path"
fi
skip "the filter being installed before the link is up: too brief to observe; network_isolation tests the order on a fake host"

echo "== the guest"
starts "its default route is the host end of its /30" "default via $DEV_HOST_IP" "$(guest dev ip route show default)"
expect "its resolver is that address" "nameserver $DEV_HOST_IP" "$(guest dev "grep -m1 '^nameserver' /etc/resolv.conf")"
expect "its proxy file names that address" "http://$DEV_HOST_IP:3128" "$(guest dev cat /run/hearth/egress.env)"
expect "agent commands get the proxy" "http://$DEV_HOST_IP:3128" "$(guest dev 'printenv https_proxy')"
expect "agent commands keep no_proxy to loopback" "localhost,127.0.0.1" "$(guest dev 'printenv no_proxy')"
login=$(printf 'printenv https_proxy\nexit\n' | as "$ALICE" ssh acme/dev 2>/dev/null | grep -F 'http://' | tail -1)
expect "a login shell gets the proxy" "http://$DEV_HOST_IP:3128" "$login"
guest dev 'systemctl show-environment' | grep -q "^https_proxy=http://$DEV_HOST_IP:3128" \
  && pass "services started later get the proxy" || fail "systemd has no https_proxy"
expect "no failed units" "" "$(guest dev 'systemctl --failed --no-legend --plain')"
expect "timesyncd does not run" inactive "$(guest dev 'systemctl is-active systemd-timesyncd || true')"
# Read between two host readings, so a slow login cannot look like clock skew.
clock_before=$(date -u +%s)
clock_guest=$(guest dev 'date -u +%s')
clock_after=$(date -u +%s)
if [ "${clock_guest:-0}" -ge $((clock_before - 2)) ] 2>/dev/null && [ "${clock_guest:-0}" -le $((clock_after + 2)) ] 2>/dev/null; then
  pass "the guest's clock matches the host's at boot"
else
  fail "the guest's clock: guest [$clock_guest], host between $clock_before and $clock_after"
fi
skip "provider sessions (hearth-guest-session): need a provider; only unit tests and a Linux compile cover them"

echo "== the allowlist"
expect "an allowed name through the proxy" 200 "$(probe dev fetch https://index.crates.io/config.json)"
expect "DNS resolves an allowed name" resolved "$(probe dev dns crates.io)"
starts "DNS refuses a name not on the list" failed "$(probe dev dns example.com)"
refused=$(probe dev proxy CONNECT refused-one.example:443)
starts "a name not on the list is refused" "403 hearth-egress: refused-one.example is not on the allowlist" "$refused"
starts "another port is refused" "403" "$(probe dev proxy CONNECT crates.io:22)"
starts "a listed address in the metadata range is refused" "403" "$(probe dev proxy GET http://169.254.169.254/)"
starts "a listed loopback address is refused" "403" "$(probe dev proxy GET http://127.0.0.1/)"
starts "a listed name resolving to loopback is refused" "403" "$(probe dev proxy CONNECT localhost:443)"
as_git=$(guest dev 'cd ~ && git clone -q --depth 1 https://github.com/octocat/Hello-World hello && git -C hello rev-parse --is-inside-work-tree')
expect "git clone through the proxy" true "$as_git"
nix_store=$(guest dev "nix --extra-experimental-features nix-command store info --store https://cache.nixos.org 2>&1 | head -1")
case "$nix_store" in *[Ee]rror*|"") fail "nix cannot reach its cache: $nix_store" ;; *) pass "nix reaches its cache" ;; esac
for tool in cargo npm pip apt-get; do
  guest dev "command -v $tool >/dev/null" || skip "$tool through the proxy: not in this image"
done
if guest dev 'command -v cargo >/dev/null'; then
  guest dev 'cd ~ && rm -rf ft && cargo new -q ft && cd ft && echo "itoa = \"1\"" >> Cargo.toml && cargo fetch -q' \
    && pass "cargo fetch through the proxy" || fail "cargo fetch"
fi
if guest dev 'command -v npm >/dev/null'; then
  guest dev 'cd ~ && npm pack --silent left-pad >/dev/null' && pass "npm through the proxy" || fail "npm"
fi
if guest dev 'command -v pip >/dev/null'; then
  guest dev 'cd ~ && pip download -q --no-deps -d pipd idna' && pass "pip download through the proxy" || fail "pip download"
fi

echo "== isolation"
starts "this machine's own proxy is reachable" open "$(probe dev tcp "$DEV_HOST_IP" 3128)"
starts "another machine's proxy is not" timeout "$(probe dev tcp "$OTHER_HOST_IP" 3128)"
starts "the host's SSH is not reachable from the guest" timeout "$(probe dev tcp "$DEV_HOST_IP" 22)"
starts "another guest is not reachable" timeout "$(probe dev tcp "$(host_field "$OTHER" .guest_ip)" 22)"
starts "nothing leaves except through the proxy" timeout "$(probe dev tcp 1.1.1.1 443)"
forward_off "IP forwarding is still off after all that"

echo "== the record"
one() { # one <name> <query tail> <description>
  if wait_sql "SELECT count(*) FROM egress_requests WHERE machine_id = '$DEV_ID' AND host = '$1' $2" 1; then
    pass "$3"
  else
    fail "$3: rows: $(sql "SELECT method, host, port, status, denied_reason FROM egress_requests WHERE host = '$1'")"
  fi
}
one index.crates.io "AND status = 200 AND kind = 'request'" "an allowed request is one row"
one refused-one.example "AND denied_reason = 'allowlist' AND status = 403" "a refused name is one row, naming why"
one 169.254.169.254 "AND denied_reason = 'private_range'" "the metadata address is one row, naming why"
one 127.0.0.1 "AND denied_reason = 'private_range'" "the loopback address is one row, naming why"
one localhost "AND denied_reason = 'private_range'" "the name resolving to loopback is one row, naming why"
wait_sql "SELECT count(*) > 0 FROM egress_requests WHERE machine_id = '$DEV_ID' AND kind = 'dns' AND host = 'example.com' AND denied_reason = 'allowlist'" t \
  && pass "a lookup of a refused name is logged, naming why" || fail "no refused DNS row for example.com"
expect "the row names the person" "$(sql "SELECT created_by FROM machines WHERE id = '$DEV_ID'")" \
  "$(sql "SELECT person_id FROM egress_requests WHERE machine_id = '$DEV_ID' AND host = 'index.crates.io' LIMIT 1")"
expect "the refusal is an audit event" 1 \
  "$(sql "SELECT count(*) FROM audit_events WHERE action = 'egress.denied' AND machine_id = '$DEV_ID' AND detail->>'name' = 'refused-one.example'")"
expect "and a papercut naming the config file" 1 \
  "$(sql "SELECT count(*) FROM papercuts p JOIN papercut_occurrences o ON o.papercut_id = p.id WHERE p.kind = 'egress' AND p.summary LIKE '%refused-one.example%' AND o.detail LIKE '%$CONFIG%'")"
EGRESS_PATH=/api/v1/teams/acme/machines/dev/egress
expect "the machine's list shows it" true \
  "$(api_body "$ALICE_TOKEN" GET "$EGRESS_PATH" | jq '[.requests[].host] | contains(["refused-one.example"])')"
expect "and hides what was allowed until asked" false \
  "$(api_body "$ALICE_TOKEN" GET "$EGRESS_PATH" | jq '[.requests[].host] | contains(["index.crates.io"])')"
expect "asked, it shows that too" true \
  "$(api_body "$ALICE_TOKEN" GET "$EGRESS_PATH?all=true" | jq '[.requests[].host] | contains(["index.crates.io"])')"
skip "how the console draws this list: its tests render it; no browser here"

echo "== asking, deciding, taking back"
e2e_in_browser "$ALICE" machine share acme/dev bob@example.test --role viewer > /dev/null
ASKS="$EGRESS_PATH/allow-requests"
expect "a name never refused cannot be asked for" 404 "$(api_status "$BOB_TOKEN" POST "$ASKS" '{"name":"never-refused.example"}')"
probe dev proxy CONNECT example.com:443 > /dev/null
wait_sql "SELECT count(*) FROM egress_requests WHERE machine_id = '$DEV_ID' AND kind = 'request' AND host = 'example.com' AND denied_reason = 'allowlist'" 1 \
  || fail "the refusal of example.com never arrived"
REQUEST=$(api_body "$BOB_TOKEN" POST "$ASKS" '{"name":"example.com"}' | jq -r .id)
[ -n "$REQUEST" ] && [ "$REQUEST" != null ] && pass "someone who may view the machine asks" || fail "asking: $REQUEST"
expect "someone who is not an instance admin cannot decide" 403 \
  "$(e2e_browser_status "$BOB" POST "/api/v1/egress/allow-requests/$REQUEST" '{"allow":true}')"
starts "and until an admin does, it is refused" 403 "$(probe dev proxy CONNECT example.com:443)"
decided=$(e2e_browser "$ALICE" POST "/api/v1/egress/allow-requests/$REQUEST" '{"allow":true}')
expect "an instance admin allows it, and the host has it" true "$(jq -r .applied <<< "$decided")"
HOST_ID=$(sql "SELECT host_id FROM machines WHERE id = '$DEV_ID'")
starts "it works at the next request, with no restart" 200 "$(probe dev proxy CONNECT example.com:443)"
expect "and DNS answers for it too" resolved "$(probe dev dns example.com)"

probe dev hold example.com 443 > "$WORK/hold.out" 2>&1 &
HOLD=$!
for _ in $(seq 1 30); do grep -q established "$WORK/hold.out" && break; sleep 0.5; done
grep -q established "$WORK/hold.out" && pass "a tunnel to it stays open" || fail "no tunnel: $(cat "$WORK/hold.out")"
removed=$(api_body "$ALICE_TOKEN" DELETE "/api/v1/egress/hosts/$HOST_ID/allowed/example.com")
expect "an instance admin removes it, and the host has that" true "$(jq -r .applied <<< "$removed")"
for _ in $(seq 1 20); do grep -q closed "$WORK/hold.out" && break; sleep 0.5; done
grep -q closed "$WORK/hold.out" && pass "removing it closes the open tunnel" || fail "the tunnel stayed open: $(cat "$WORK/hold.out")"
kill "$HOLD" 2>/dev/null
starts "and new requests are refused" 403 "$(probe dev proxy CONNECT example.com:443)"
starts "and DNS refuses it again" failed "$(probe dev dns example.com)"
wait_sql "SELECT count(*) FROM egress_requests WHERE machine_id = '$DEV_ID' AND host = 'example.com' AND denied_reason = 'revoked'" 1 \
  && pass "the closed tunnel's row says why" || fail "no revoked row"
for action in requested approved removed; do
  expect "$action is audited" 1 "$(sql "SELECT count(*) FROM audit_events WHERE action = 'egress.allow.$action' AND detail->>'name' = 'example.com'")"
done

echo "== stopping and starting the proxy"
egress_stop
expect "with it stopped, the machine keeps its route" "default via $DEV_HOST_IP" \
  "$(guest dev ip route show default | awk '{print $1, $2, $3}')"
starts "and the proxy refuses at once" refused "$(probe dev tcp "$DEV_HOST_IP" 3128)"
egress_start || fail "hearth-egress did not start again"
for _ in $(seq 1 20); do [ "$(probe dev fetch https://index.crates.io/config.json)" = 200 ] && break; sleep 0.5; done
expect "started again, it works with no machine restart" 200 "$(probe dev fetch https://index.crates.io/config.json)"

echo "== a machine going down and coming back"
e2e_in_browser "$ALICE" machine stop acme/other > /dev/null
sleep 1
ss -ltn | grep -q "$OTHER_HOST_IP:3128" && fail "a stopped machine still has a listener" || pass "a stopped machine has no listener"
as "$ALICE" machine start acme/other > /dev/null
sleep 1
ss -ltn | grep -q "$OTHER_HOST_IP:3128" && pass "a started machine has its listener again" || fail "no listener after a restart"
expect "and reaches out" 200 "$(probe other fetch https://index.crates.io/config.json)"

for machine_name in dev other; do
  e2e_in_browser "$ALICE" machine stop "acme/$machine_name" > /dev/null
  e2e_in_browser "$ALICE" machine delete "acme/$machine_name" > /dev/null
done
forward_off "IP forwarding is off at the end"

echo
echo "$skips check(s) skipped: see each SKIP for what it did not prove"
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"
  tail -20 "$WORK/control.log"
  [ "$INSTALLED" = 0 ] && tail -20 "$WORK/egress.log"
  exit 1
fi
