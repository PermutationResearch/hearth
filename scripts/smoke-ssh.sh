#!/usr/bin/env bash
# Slice 2 step 4 smoke test: from sign-in to a root shell on a real machine
# with a five-minute SSH certificate. Run as a user with sudo on a Linux host
# with KVM, ZFS, firecracker, /usr/local/bin/hearth-host, Postgres (CREATEDB
# role for this user), Dex and the release build of hearth-control/hearth.
#
#   scripts/smoke-ssh.sh --kernel vmlinux --rootfs-squashfs ubuntu.squashfs
#
# Uses its own host state root and pool (the forced command passes --root
# and --pool), so a real /var/lib/hearth is never touched. Everything it
# creates is removed at exit, and root's authorized_keys is restored.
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
HROOT=/var/lib/hearth-e2e
HPOOL=hearthe2e
HPOOL_FILE=/var/lib/hearthe2e.img
HH="/usr/local/bin/hearth-host --root $HROOT --pool $HPOOL"
AK=/root/.ssh/authorized_keys
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }

cleanup() {
  set +e
  for m in $(sudo ls "$HROOT/machines" 2>/dev/null); do
    sudo $HH machine stop "$m" >/dev/null 2>&1
    sudo $HH machine delete "$m" >/dev/null 2>&1
  done
  sudo zpool destroy "$HPOOL" 2>/dev/null
  sudo rm -rf "$HROOT" "$HPOOL_FILE"
  if sudo test -e "$WORK/authorized_keys.orig"; then sudo cp "$WORK/authorized_keys.orig" "$AK"
  elif sudo test -e "$WORK/authorized_keys.absent"; then sudo rm -f "$AK"; fi
  e2e_cleanup
  sudo rm -rf "$WORK"
}
trap cleanup EXIT

# --- host with an image ----------------------------------------------------
sudo truncate -s 8G "$HPOOL_FILE"
sudo zpool create -f "$HPOOL" "$HPOOL_FILE"
sudo $HH image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 >/dev/null

# --- identity provider, control plane, host enrollment -----------------------
ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
BOB_ID=41331323-6f44-45e6-b3b9-2c4b60c02be5
e2e_start_dex "alice:$ALICE_ID" "bob:$BOB_ID"
e2e_start_control "$ALICE_ID" "$HH"
hc() { "$HC" --config "$WORK/control.toml" "$@"; }
if sudo test -e "$AK"; then sudo cp "$AK" "$WORK/authorized_keys.orig"; else sudo touch "$WORK/authorized_keys.absent"; fi
sudo cat /etc/ssh/ssh_host_ed25519_key.pub > "$WORK/host.pub"
hc host enroll local --ssh root@127.0.0.1 --host-key-file "$WORK/host.pub" | tail -1 | sudo tee -a "$AK" >/dev/null
sudo chmod 600 "$AK"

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

# --- hearth ssh ------------------------------------------------------------------
got=$(as "$ALICE" ssh acme/dev -- cat /proc/sys/kernel/hostname 2>&1 || true)
[ "$got" = "$PRINCIPAL" ] && pass "hearth ssh logs in with a certificate (host $got)" || fail "hearth ssh: $got"

cert="$ALICE/hearth/certs/dev.acme.hearth-cert.pub"
ssh-keygen -L -f "$cert" > "$WORK/cert.txt"
grep -q "$PRINCIPAL" "$WORK/cert.txt" && pass "the certificate names only this machine ($PRINCIPAL)" || fail "certificate: $(cat "$WORK/cert.txt")"
[ "$(stat -c %a "$cert")" = 600 ] && pass "the certificate file is private" || fail "cert mode $(stat -c %a "$cert")"

# --- plain ssh through the generated config ---------------------------------------
as "$ALICE" config ssh > /dev/null
rm -f "$cert"   # only the certificate the ProxyCommand fetches may be used
got=$(XDG_CONFIG_HOME="$ALICE" ssh -F "$ALICE/hearth/ssh_config" -o BatchMode=yes dev.acme.hearth whoami 2>&1 || true)
[ "$got" = root ] && pass "plain ssh dev.acme.hearth works via the generated config" || fail "plain ssh: $got"

# --- access follows grants ---------------------------------------------------------
if as "$BOB" ssh acme/dev -- true > "$WORK/bob.out" 2>&1; then
  fail "bob got in without a grant"
else
  grep -q 403 "$WORK/bob.out" && pass "a member without a grant gets no certificate" || fail "bob refused for another reason: $(cat "$WORK/bob.out")"
fi
as "$ALICE" machine share acme/dev bob@example.test --role editor > /dev/null
got=$(as "$BOB" ssh acme/dev -- whoami 2>&1 || true)
[ "$got" = root ] && pass "after sharing, bob gets in" || fail "bob after share: $got"
as "$ALICE" machine unshare acme/dev bob@example.test > /dev/null
if as "$BOB" ssh acme/dev -- true > /dev/null 2>&1; then fail "bob still gets a certificate after unshare"; else pass "after unsharing, bob gets no new certificate"; fi

# --- the record ------------------------------------------------------------------------
issued=$(psql -h /var/run/postgresql -d "$E2E_DB" -tAc "SELECT count(*) FROM ssh_certificates")
[ "$issued" -ge 3 ] && pass "every certificate is recorded ($issued)" || fail "ssh_certificates rows: $issued"
audit=$(as "$ALICE" team audit acme --limit 200)
echo "$audit" | grep -q "denied .*bob@example.test .*machine.ssh" && pass "the refusals are audited" || fail "no audited ssh denial"

as "$ALICE" machine stop acme/dev > /dev/null
as "$ALICE" machine delete acme/dev > /dev/null
[ -z "$(sudo ls "$HROOT/machines")" ] && pass "machine stopped and deleted through the API" || fail "machine left on the host"

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else
  echo "SMOKE FAILED: $fails check(s)"; tail -20 "$WORK/control.log"; exit 1
fi
