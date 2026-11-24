#!/usr/bin/env bash
# C02 part 2, after the controlled host reboot. Run as root with host.env.
set -uo pipefail
G=/var/lib/hearth-gate
HH=/usr/local/bin/hearth-host
KERNEL=$G/images/vmlinux-6.1.155
SQUASH=$G/images/ubuntu-24.04.squashfs
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
note() { echo "NOTE  $*"; }
boot=$(cat /proc/sys/kernel/random/boot_id)
note "host boot_id $boot; up $(uptime -p)"
grep -q "$(cut -d' ' -f2 $G/c02-expected-marker)" <<< "$boot" && fail "boot_id unchanged" || pass "boot_id changed"
note "zfs-load-module: $(systemctl is-active zfs-load-module.service); system: $(systemctl is-system-running)"
# The transient anchor (mac-bridge-host.md workaround) does not survive a reboot.
systemd-run --unit=hearth-jail-anchor --slice=hearth.slice -p MemoryAccounting=yes -p TasksAccounting=yes \
  -p Description="Hearth jail controller anchor (x86 gate, transient)" /usr/bin/sleep infinity >/dev/null 2>&1
sleep 1
note "hearth.slice subtree_control: $(cat /sys/fs/cgroup/hearth.slice/cgroup.subtree_control 2>&1)"

echo "== pools"
note "imported after boot: $(zpool list -H -o name | tr '\n' ' ')"
for p in hearthc02kill hearthc02reboot; do
  if ! zpool list -H -o name | grep -qx "$p"; then
    zpool import -d $G "$p" && pass "imported $p" || fail "import $p"
  else
    pass "$p already imported at boot"
  fi
done

echo "== K: reconcile unblocks writers"
export HEARTH_ROOT=$G/c02-kill HEARTH_POOL=hearthc02kill
out=$("$HH" filesystem reconcile 2>&1) && pass "filesystem reconcile after reboot" || fail "reconcile: $out"
[ -e "$HEARTH_ROOT/filesystem-incomplete.json" ] && fail "intent still present" || pass "helper intent cleared"
for f in "$HEARTH_ROOT"/imports/*.json; do
  [ -e "$f" ] || continue
  id=$(basename "$f" .json)
  out=$("$HH" image recover "$id" 2>&1) && pass "image recover $id: $out" || fail "image recover $id: $out"
done
out=$("$HH" image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 2>&1) \
  && pass "a disk writer runs again: $out" || fail "import after reconcile: $out"

echo "== R: the kept machine's marker survived"
export HEARTH_ROOT=$G/c02-reboot HEARTH_POOL=hearthc02reboot
CERTS=$G/c02-certs
note "keeper before start: $("$HH" machine show keeper | jq -c '{guest_ip, power}')"
reply=$(jq -nc '{op:"start",name:"keeper",accounts:[{name:"alice",uid:2000}]}' | "$HH" rpc)
jq -e '.ok == true' <<< "$reply" >/dev/null && pass "keeper started after reboot" || fail "keeper start: $reply"
ip=$("$HH" machine show keeper | jq -r .guest_ip)
ssh-keygen -q -s "$CERTS/ca" -I for-keeper -n keeper.alice -V -1m:+4m "$CERTS/for-keeper.pub"
got=$(ssh -i "$CERTS/for-keeper" -o CertificateFile="$CERTS/for-keeper-cert.pub" -o IdentitiesOnly=yes \
  -o UserKnownHostsFile="$HEARTH_ROOT/machines/keeper/known_hosts" -o StrictHostKeyChecking=yes \
  -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR "alice@$ip" 'cat /home/alice/reboot-marker')
[ "$got" = "$(cat $G/c02-expected-marker)" ] && pass "marker survived the host reboot: $got" || fail "marker after reboot: [$got]"
echo
[ "$fails" = 0 ] && echo "C02 POST PASSED" || { echo "C02 POST FAILED: $fails"; exit 1; }
