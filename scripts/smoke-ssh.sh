#!/usr/bin/env bash
# Slice 2 step 4 smoke test, with slice 3 piece 1 accounts: from sign-in to
# the person's own account on a real machine with a five-minute SSH
# certificate, sudo as an explicit grant, and access that follows grants.
# Run as a user with sudo on a Linux host with KVM, ZFS, firecracker,
# /usr/local/bin/hearth-host, Postgres (CREATEDB role for this user), Dex and
# the release build of hearth-control/hearth.
#
#   scripts/smoke-ssh.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs \
#     [--nixos-kernel result-1 --nixos-rootfs-ext4 result]
#
# The NixOS pair (`nix build ./images/nixos#rootfs ./images/nixos#kernel`) adds
# a pass that proves sudo itself; the CI Ubuntu image has no sudo binary.
#
# Uses its own host state root and pool (the forced command passes --root
# and --pool), so a real /var/lib/hearth is never touched. Everything it
# creates is removed at exit, and root's authorized_keys is restored.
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
trap 'e2e_cleanup; sudo rm -rf "$WORK"' EXIT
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
as "$ALICE" team add acme bob@example.test --role member >/dev/null

# --- a real machine, created and started through the API ---------------------
as "$ALICE" machine create acme/dev --image ubuntu --mem-mib 512 > "$WORK/created.json"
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

# --- sudo is an explicit grant; grants apply at the next start ---------------------
# The CI Ubuntu image has no sudo binary: the grant is still recorded and
# written here, and the NixOS pass proves sudo itself.
has_sudo=0
as "$ALICE" ssh acme/dev -- test -x /usr/bin/sudo 2>/dev/null && has_sudo=1
sudo_works() { as "$1" ssh "$2" -- sudo -n true > /dev/null 2>&1; }
if [ "$has_sudo" = 1 ]; then
  if sudo_works "$ALICE" acme/dev; then fail "the owner has sudo without a grant"; else pass "no sudo without a grant, not even for the owner"; fi
fi
as "$ALICE" machine sudo acme/dev alice on > /dev/null
granted=$(as "$ALICE" machine accounts acme/dev | jq -r '.[] | select(.login == "alice") | .sudo')
[ "$granted" = true ] && pass "the owner's sudo grant is recorded" || fail "alice's sudo: $granted"
as "$ALICE" team audit acme --limit 200 | grep -q "machine.configure" && pass "the sudo grant is audited" || fail "no audited sudo grant"
if [ "$has_sudo" = 1 ]; then
  if sudo_works "$ALICE" acme/dev; then fail "sudo applied before the next start"; else pass "a sudo grant waits for the next start"; fi
fi

if as "$BOB" ssh acme/dev -- true > "$WORK/bob.out" 2>&1; then
  fail "bob got in without a grant"
else
  grep -q 403 "$WORK/bob.out" && pass "a member without a grant gets no certificate" || fail "bob refused for another reason: $(cat "$WORK/bob.out")"
fi
as "$ALICE" machine share acme/dev bob@example.test --role editor > /dev/null
if as "$BOB" ssh acme/dev -- true > "$WORK/bob.out" 2>&1; then
  fail "bob got in before his account was written"
else
  grep -q "next starts" "$WORK/bob.out" && pass "a running machine says bob's account comes at its next start" || fail "bob before restart: $(cat "$WORK/bob.out")"
fi

as "$ALICE" machine stop acme/dev > /dev/null
as "$ALICE" machine start acme/dev > /dev/null
if [ "$has_sudo" = 1 ]; then
  got=$(as "$ALICE" ssh acme/dev -- sudo -n id -un 2>&1 || true)
  [ "$got" = root ] && pass "after a restart, alice's granted sudo works" || fail "sudo after grant: $got"
  if sudo_works "$BOB" acme/dev; then fail "bob has sudo without a grant"; else pass "bob has no sudo"; fi
else
  echo "SKIP  sudo itself on this image (no sudo binary); see the NixOS pass"
fi
got=$(as "$BOB" ssh acme/dev -- id -un 2>&1 || true)
[ "$got" = bob ] && pass "after sharing and a restart, bob gets in as bob" || fail "bob after share: $got"
if as "$BOB" ssh acme/dev -- ls /home/alice > /dev/null 2>&1; then fail "bob can read alice's home"; else pass "bob cannot read alice's home"; fi

as "$ALICE" machine unshare acme/dev bob@example.test > /dev/null
if as "$BOB" ssh acme/dev -- true > /dev/null 2>&1; then fail "bob still gets a certificate after unshare"; else pass "after unsharing, bob gets no new certificate"; fi
status=$(as "$ALICE" machine accounts acme/dev | jq -r '.[] | select(.login == "bob") | .status')
[ "$status" = locks_at_next_start ] && pass "bob's account locks at the next start" || fail "bob's status: $status"
as "$ALICE" machine stop acme/dev > /dev/null
as "$ALICE" machine start acme/dev > /dev/null
shell=$(as "$ALICE" ssh acme/dev -- getent passwd bob 2>/dev/null | cut -d: -f7)
[ "$shell" = /usr/sbin/nologin ] && pass "after the restart bob's account is locked" || fail "bob's shell: $shell"
as "$ALICE" ssh acme/dev -- test -d /home/bob && pass "bob's home is kept" || fail "bob's home is gone"

# --- the record ------------------------------------------------------------------------
issued=$(psql -h /var/run/postgresql -d "$E2E_DB" -tAc "SELECT count(*) FROM ssh_certificates")
[ "$issued" -ge 5 ] && pass "every certificate is recorded ($issued)" || fail "ssh_certificates rows: $issued"
audit=$(as "$ALICE" team audit acme --limit 200)
echo "$audit" | grep -q "denied .*bob@example.test .*machine.ssh" && pass "the refusals are audited" || fail "no audited ssh denial"

as "$ALICE" machine stop acme/dev > /dev/null
as "$ALICE" machine delete acme/dev > /dev/null

# --- NixOS: accounts through activation, and sudo itself --------------------------------
if [ -n "$NIX_KERNEL" ]; then
  sudo $E2E_HH image import nixos --os nixos --kernel "$NIX_KERNEL" --rootfs-ext4 "$NIX_EXT4" --size-gib 4 > /dev/null
  as "$ALICE" machine create acme/nix --image nixos --mem-mib 1024 > /dev/null
  as "$ALICE" machine sudo acme/nix alice on > /dev/null
  as "$ALICE" machine start acme/nix > /dev/null
  got=$(as "$ALICE" ssh acme/nix -- id -un 2>&1 || true)
  [ "$got" = alice ] && pass "NixOS: alice logs in to her own account" || fail "NixOS login: $got"
  shell=$(as "$ALICE" ssh acme/nix -- getent passwd alice 2>/dev/null | cut -d: -f7)
  [ "$shell" = /run/current-system/sw/bin/bash ] && pass "NixOS: her shell is the system profile's bash" || fail "NixOS shell: $shell"
  got=$(as "$ALICE" ssh acme/nix -- sudo -n id -un 2>&1 || true)
  [ "$got" = root ] && pass "NixOS: granted sudo works" || fail "NixOS sudo: $got"
  failed=$(as "$ALICE" ssh acme/nix -- systemctl --failed --no-legend --plain 2>/dev/null | wc -l)
  [ "$failed" = 0 ] && pass "NixOS: no failed units with accounts written" || fail "NixOS failed units: $failed"
  as "$ALICE" ssh acme/nix -- 'echo kept > ~/nix-marker && sync' > /dev/null
  as "$ALICE" machine sudo acme/nix alice off > /dev/null
  as "$ALICE" machine stop acme/nix > /dev/null
  as "$ALICE" machine start acme/nix > /dev/null
  got=$(as "$ALICE" ssh acme/nix -- cat /home/alice/nix-marker 2>&1 || true)
  [ "$got" = kept ] && pass "NixOS: the account and its home survive the next boot's activation" || fail "NixOS after restart: $got"
  if sudo_works "$ALICE" acme/nix; then fail "NixOS: revoked sudo still works"; else pass "NixOS: revoked sudo is gone after the next start"; fi
  as "$ALICE" machine stop acme/nix > /dev/null
  as "$ALICE" machine delete acme/nix > /dev/null
fi
[ -z "$(sudo ls "$HROOT/machines")" ] && pass "machines stopped and deleted through the API" || fail "machine left on the host"

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -20 "$WORK/control.log"; exit 1
fi
