#!/usr/bin/env bash
# C02 steps the slice-1 smoke does not cover, part 1 (before the host reboot).
# Run as root with /var/lib/hearth-gate/host.env in the environment.
#   K: a filesystem helper killed mid-import must block disk writers.
#   R: a kept machine writes and syncs a marker, then stays running for the reboot.
set -uo pipefail
G=/var/lib/hearth-gate
HH=/usr/local/bin/hearth-host
KERNEL=$G/images/vmlinux-6.1.155
SQUASH=$G/images/ubuntu-24.04.squashfs
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
note() { echo "NOTE  $*"; }
boot_id() { cat /proc/sys/kernel/random/boot_id; }
note "host boot_id $(boot_id)"
note "uname $(uname -srm); $(systemctl --version | head -1); virt $(systemd-detect-virt)"

make_pool() { # make_pool <root> <pool> <file>
  [ -e "$1" ] || [ -e "$3" ] && { echo "refusing pre-existing $1 or $3" >&2; exit 2; }
  zpool list -H -o name | grep -qx "$2" && { echo "refusing pre-existing pool $2" >&2; exit 2; }
  install -d -m 0700 "$1"
  truncate -s 8G "$3"; chmod 0600 "$3"
  zpool create "$2" "$3"
}

echo "== K: killed filesystem helper"
export HEARTH_ROOT=$G/c02-kill HEARTH_POOL=hearthc02kill
make_pool "$HEARTH_ROOT" "$HEARTH_POOL" $G/c02-kill.img
before=$(systemctl list-units --plain --no-legend 'hearth-fs-*' | awk '{print $1}' | sort)
"$HH" image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 > $G/c02-kill-import.out 2>&1 &
import_pid=$!
unit=""
for _ in $(seq 1 300); do
  unit=$(systemctl list-units --plain --no-legend --state=active,activating 'hearth-fs-*' | awk '{print $1}' | grep -vxF -e "$before" | head -1)
  [ -n "$unit" ] && break
  sleep 0.05
done
if [ -z "$unit" ]; then
  fail "no helper unit appeared to kill"
else
  note "killing $unit (main pid $(systemctl show -p MainPID --value "$unit"))"
  systemctl kill --signal=SIGKILL "$unit"
fi
wait "$import_pid"; rc=$?
note "import exit $rc: $(tr '\n' ' ' < $G/c02-kill-import.out)"
[ "$rc" != 0 ] && pass "import with a killed helper fails" || fail "import with a killed helper returned 0"
[ -f "$HEARTH_ROOT/filesystem-incomplete.json" ] && pass "helper intent retained" || fail "no filesystem-incomplete.json after a killed helper"
note "intent $(cat "$HEARTH_ROOT/filesystem-incomplete.json" 2>/dev/null)"
out=$("$HH" image import ubuntu2 --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 2>&1); rc=$?
case "$rc:$out" in
  0:*) fail "a second import ran while helper ownership was incomplete" ;;
  *"ownership incomplete"*) pass "disk writers blocked: $out" ;;
  *) fail "second import failed for another reason: $out" ;;
esac
out=$("$HH" filesystem reconcile 2>&1); rc=$?
case "$rc:$out" in
  0:*) fail "reconcile succeeded in the same boot" ;;
  *"reboot before reconciliation"*) pass "reconcile refuses in the same boot: $out" ;;
  *) fail "reconcile refused for another reason: $out" ;;
esac
pgrep -af 'qemu-system|hearth-fs-worker' && note "helper processes above still exist" || pass "no helper process survives the kill"

echo "== R: kept machine for the reboot"
export HEARTH_ROOT=$G/c02-reboot HEARTH_POOL=hearthc02reboot
make_pool "$HEARTH_ROOT" "$HEARTH_POOL" $G/c02-reboot.img
CERTS=$G/c02-certs
install -d -m 0700 "$CERTS"
ssh-keygen -q -t ed25519 -N '' -C hearth-c02-ca -f "$CERTS/ca"
ssh-keygen -q -t ed25519 -N '' -f "$CERTS/for-keeper"
"$HH" image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 || { fail "keeper image import"; exit 1; }
"$HH" machine create keeper --image ubuntu --vcpus 2 --mem-mib 512 --user-ca "$CERTS/ca.pub" || { fail "keeper create"; exit 1; }
reply=$(jq -nc '{op:"start",name:"keeper",accounts:[{name:"alice",uid:2000}]}' | "$HH" rpc)
jq -e '.ok == true' <<< "$reply" >/dev/null && pass "keeper started" || { fail "keeper start: $reply"; exit 1; }
ip=$("$HH" machine show keeper | jq -r .guest_ip)
on() {
  ssh-keygen -q -s "$CERTS/ca" -I for-keeper -n keeper.alice -V -1m:+4m "$CERTS/for-keeper.pub"
  ssh -i "$CERTS/for-keeper" -o CertificateFile="$CERTS/for-keeper-cert.pub" -o IdentitiesOnly=yes \
    -o UserKnownHostsFile="$HEARTH_ROOT/machines/keeper/known_hosts" -o StrictHostKeyChecking=yes \
    -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR "alice@$ip" "$1"
}
marker="c02 $(boot_id) $(date -u +%FT%TZ)"
printf '%s\n' "$marker" > $G/c02-expected-marker
on "printf '%s\n' '$marker' > /home/alice/reboot-marker && sync" && pass "marker written and synced" || fail "marker write"
got=$(on 'cat /home/alice/reboot-marker')
[ "$got" = "$marker" ] && pass "marker reads back before reboot" || fail "marker readback: [$got]"
note "keeper $("$HH" machine show keeper | jq -c '{guest_ip, power}')"
echo
[ "$fails" = 0 ] && echo "C02 PRE PASSED" || { echo "C02 PRE FAILED: $fails"; exit 1; }
