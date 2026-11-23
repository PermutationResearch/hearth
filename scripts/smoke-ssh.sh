#!/usr/bin/env bash
# Slice 2 step 4 smoke test, with slice 3 piece 1 accounts: from sign-in to
# the person's own account on a real machine with a five-minute SSH
# certificate, no guest sudo, and access that follows explicit machine grants.
# Run as a user with sudo on a Linux host with KVM, ZFS, firecracker,
# /usr/local/bin/hearth-host, Postgres (CREATEDB role for this user), Dex and
# the release build of hearth-control/hearth.
#
#   scripts/smoke-ssh.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs \
#     [--nixos-kernel result-1 --nixos-rootfs-ext4 result]
#
# The NixOS pair (`nix build ./images/nixos#rootfs ./images/nixos#kernel`) adds
# a pass that proves sudo denial; the CI Ubuntu image may have no sudo binary.
#
# Uses its own host state root and pool (the forced command passes --root
# and --pool), so a real /var/lib/hearth is never touched. Proven-owned
# resources are removed at exit; uncertain state and changed SSH keys remain.
set -euo pipefail

KERNEL="" SQUASH="" NIX_KERNEL="" NIX_EXT4=""
while [ $# -gt 0 ]; do
  case "$1" in
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --nixos-kernel) NIX_KERNEL="$2"; shift 2 ;;
    --nixos-rootfs-ext4) NIX_EXT4="$2"; shift 2 ;;
    *) sed -n '2,17p' "$0"; exit 2 ;;
  esac
done
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,17p' "$0"; exit 2; }
[ -z "$NIX_KERNEL$NIX_EXT4" ] || { [ -n "$NIX_KERNEL" ] && [ -n "$NIX_EXT4" ]; } \
  || { echo "--nixos-kernel and --nixos-rootfs-ext4 go together" >&2; exit 2; }

WORK=$(mktemp -d)
source "$(dirname "$0")/lib/e2e.sh"
trap e2e_on_exit EXIT
HROOT=$E2E_HROOT
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }

ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_setup_host "$KERNEL" "$SQUASH"
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
e2e_start_control "$ALICE_ID" "$E2E_HH"
e2e_enroll_host

ALICE="$WORK/alice"; BOB="$WORK/bob"
as() { local who="$1"; shift; XDG_CONFIG_HOME="$who" "$HEARTH" "$@"; }
e2e_login "$ALICE" alice@example.test >/dev/null
e2e_login "$BOB" bob@example.test >/dev/null
as "$ALICE" team create acme Acme >/dev/null
e2e_in_browser "$ALICE" team add acme bob@example.test --role member >/dev/null

# --- a real machine, created and started through the API ---------------------
e2e_in_browser "$ALICE" machine create acme/dev --image ubuntu --mem-mib 512 > "$WORK/created.json"
PRINCIPAL=$(jq -r .host_machine_name "$WORK/created.json")
as "$ALICE" machine start acme/dev > /dev/null
[ "$(as "$ALICE" machine show acme/dev | jq -r .state)" = running ] && pass "machine created and started through the API" || fail "machine not running"

# --- hearth ssh: the person's own account -----------------------------------------
got=$(as "$ALICE" ssh acme/dev -- cat /proc/sys/kernel/hostname 2>&1 || true)
[ "$got" = "$PRINCIPAL" ] && pass "hearth ssh logs in with a certificate (host $got)" || fail "hearth ssh: $got"
got=$(as "$ALICE" ssh acme/dev -- id -un 2>&1 || true)
[ "$got" = alice ] && pass "alice logs in as her own account, not root" || fail "login: $got"
got=$(as "$ALICE" ssh acme/dev -- printenv HOME 2>&1 || true)
[ "$got" = /home/alice ] && pass "her home is /home/alice" || fail "home: $got"

cert="$ALICE/hearth/certs/dev.acme.hearth-cert.pub"
ssh-keygen -L -f "$cert" > "$WORK/cert.txt"
principals=$(awk '/Principals:/{f=1; next} /:/{f=0} f{print $1}' "$WORK/cert.txt")
[ "$principals" = "$PRINCIPAL.alice" ] && pass "the certificate names one person on one machine ($principals)" || fail "certificate principals: $principals"
[ "$(stat -c %a "$cert")" = 600 ] && pass "the certificate file is private" || fail "cert mode $(stat -c %a "$cert")"

# --- plain ssh through the generated config ---------------------------------------
as "$ALICE" config ssh > /dev/null
rm -f "$cert"   # only the certificate the ProxyCommand fetches may be used
plain() { XDG_CONFIG_HOME="$ALICE" ssh -F "$ALICE/hearth/ssh_config" -o BatchMode=yes "$@"; }
got=$(plain dev.acme.hearth whoami 2>&1 || true)
[ "$got" = alice ] && pass "plain ssh dev.acme.hearth logs in as alice via the generated config" || fail "plain ssh: $got"
if plain -l root dev.acme.hearth true > "$WORK/root.out" 2>&1; then
  fail "alice's certificate logs in as root"
else
  pass "no certificate logs in as root"
fi

# --- every managed human lineage is unprivileged -----------------------------
# Listing permissions is deliberately benign: never run a command as root.
unprivileged() {
  local who="$1" machine="$2" label="$3" got
  got=$(as "$who" ssh "$machine" -- "awk '/^NoNewPrivs:/ {print \$2}' /proc/self/status" 2>&1) || { fail "$label: session failed: $got"; return; }
  [ "$got" = 1 ] && pass "$label: no_new_privs is set" || fail "$label: NoNewPrivs=$got"
  if as "$who" ssh "$machine" -- 'command -v sudo >/dev/null' 2>/dev/null; then
    if as "$who" ssh "$machine" -- sudo -n -l > "$WORK/sudo-list.out" 2>&1; then
      fail "$label: sudo permission listing succeeded"
    else
      pass "$label: sudo permission listing is denied"
    fi
  else
    echo "SKIP  $label: sudo binary absent; no_new_privs checked independently"
  fi
}
unprivileged "$ALICE" acme/dev "owner command session"
# An ordinary interactive login must not inherit the old human-sudo exception.
got=$(printf '%s\n' "awk '/^NoNewPrivs:/ {print \$2}' /proc/self/status" 'exit' | plain -T dev.acme.hearth 2>&1) || fail "owner interactive session failed: $got"
printf '%s\n' "$got" | grep -qx 1 && pass "owner interactive login has no_new_privs" || fail "interactive NoNewPrivs: $got"

if as "$BOB" ssh acme/dev -- true > "$WORK/bob.out" 2>&1; then
  fail "bob got in without a grant"
else
  grep -q 403 "$WORK/bob.out" && pass "a member without a grant gets no certificate" || fail "bob refused for another reason: $(cat "$WORK/bob.out")"
fi
e2e_in_browser "$ALICE" machine share acme/dev bob@example.test --role editor > /dev/null
if as "$BOB" ssh acme/dev -- true > "$WORK/bob.out" 2>&1; then
  fail "bob got in before his account was written"
else
  grep -q "next starts" "$WORK/bob.out" && pass "a running machine says bob's account comes at its next start" || fail "bob before restart: $(cat "$WORK/bob.out")"
fi

e2e_in_browser "$ALICE" machine stop acme/dev > /dev/null
as "$ALICE" machine start acme/dev > /dev/null
unprivileged "$ALICE" acme/dev "owner after restart"
unprivileged "$BOB" acme/dev "editor after restart"
got=$(as "$BOB" ssh acme/dev -- id -un 2>&1 || true)
[ "$got" = bob ] && pass "after sharing and a restart, bob gets in as bob" || fail "bob after share: $got"
if as "$BOB" ssh acme/dev -- ls /home/alice > /dev/null 2>&1; then fail "bob can read alice's home"; else pass "bob cannot read alice's home"; fi

as "$ALICE" machine unshare acme/dev bob@example.test > /dev/null
if as "$BOB" ssh acme/dev -- true > /dev/null 2>&1; then fail "bob still gets a certificate after unshare"; else pass "after unsharing, bob gets no new certificate"; fi
status=$(as "$ALICE" machine accounts acme/dev | jq -r '.[] | select(.login == "bob") | .status')
[ "$status" = locks_at_next_start ] && pass "bob's account locks at the next start" || fail "bob's status: $status"
e2e_in_browser "$ALICE" machine stop acme/dev > /dev/null
as "$ALICE" machine start acme/dev > /dev/null
shell=$(as "$ALICE" ssh acme/dev -- getent passwd bob 2>/dev/null | cut -d: -f7)
[ "$shell" = /usr/sbin/nologin ] && pass "after the restart bob's account is locked" || fail "bob's shell: $shell"
as "$ALICE" ssh acme/dev -- test -d /home/bob && pass "bob's home is kept" || fail "bob's home is gone"

# --- the record ------------------------------------------------------------------------
issued=$(psql -h /var/run/postgresql -d "$E2E_DB" -tAc "SELECT count(*) FROM ssh_certificates")
[ "$issued" -ge 5 ] && pass "every certificate is recorded ($issued)" || fail "ssh_certificates rows: $issued"
audit=$(as "$ALICE" team audit acme --limit 200)
echo "$audit" | grep -q "denied .*bob@example.test .*machine.ssh" && pass "the refusals are audited" || fail "no audited ssh denial"

e2e_in_browser "$ALICE" machine stop acme/dev > /dev/null
e2e_in_browser "$ALICE" machine delete acme/dev > /dev/null

# --- NixOS: accounts through activation, and sudo itself --------------------------------
if [ -n "$NIX_KERNEL" ]; then
  sudo $E2E_HH image import nixos --os nixos --kernel "$NIX_KERNEL" --rootfs-ext4 "$NIX_EXT4" --size-gib 4 > /dev/null
  e2e_in_browser "$ALICE" machine create acme/nix --image nixos --mem-mib 1024 > /dev/null
  as "$ALICE" machine start acme/nix > /dev/null
  got=$(as "$ALICE" ssh acme/nix -- id -un 2>&1 || true)
  [ "$got" = alice ] && pass "NixOS: alice logs in to her own account" || fail "NixOS login: $got"
  shell=$(as "$ALICE" ssh acme/nix -- getent passwd alice 2>/dev/null | cut -d: -f7)
  [ "$shell" = /etc/hearth/login-shell ] && pass "NixOS: her shell is the fixed admission dispatcher" || fail "NixOS shell: $shell"
  unprivileged "$ALICE" acme/nix "NixOS owner"
  failed=$(as "$ALICE" ssh acme/nix -- systemctl --failed --no-legend --plain 2>/dev/null | wc -l)
  [ "$failed" = 0 ] && pass "NixOS: no failed units with accounts written" || fail "NixOS failed units: $failed"
  as "$ALICE" ssh acme/nix -- 'echo kept > ~/nix-marker && sync' > /dev/null
  e2e_in_browser "$ALICE" machine stop acme/nix > /dev/null
  as "$ALICE" machine start acme/nix > /dev/null
  got=$(as "$ALICE" ssh acme/nix -- cat /home/alice/nix-marker 2>&1 || true)
  [ "$got" = kept ] && pass "NixOS: the account and its home survive the next boot's activation" || fail "NixOS after restart: $got"
  unprivileged "$ALICE" acme/nix "NixOS owner after restart"
  e2e_in_browser "$ALICE" machine stop acme/nix > /dev/null
  e2e_in_browser "$ALICE" machine delete acme/nix > /dev/null
fi
[ -z "$(sudo ls "$HROOT/machines")" ] && pass "machines stopped and deleted through the API" || fail "machine left on the host"

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -20 "$WORK/control.log"; exit 1
fi
