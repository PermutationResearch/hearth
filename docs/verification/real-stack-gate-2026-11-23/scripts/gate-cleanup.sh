#!/usr/bin/env bash
# Remove the gate's test state (pools, roots, backing files, test CA). Installed
# software, images, host.env and logs stay. Run as root with host.env.
set -uo pipefail
G=/var/lib/hearth-gate
HH=/usr/local/bin/hearth-host
drop() { # drop <root> <pool> <file>
  zpool destroy "$2" && rm -f -- "$3" && rm -rf -- "$1" && echo "removed $1, pool $2, $3"
}
echo "== smoke 1 retained state (helper failure, boot 8caa8da8)"
export HEARTH_ROOT=$(ls -d /var/lib/hearth-smoke-c849* 2>/dev/null | head -1) HEARTH_POOL=hearthsmokec849e102ab55ccd7377b8a76
if [ -n "$HEARTH_ROOT" ]; then
  "$HH" filesystem reconcile && echo "reconciled"
  "$HH" image recover de71af72b01198195c4c9d17a0b6984f
  [ -e "$HEARTH_ROOT/filesystem-incomplete.json" ] && echo "intent still present; not removing" || drop "$HEARTH_ROOT" "$HEARTH_POOL" "/var/lib/hearthsmoke-c849e102ab55ccd7377b8a76.img"
fi
echo "== C02 reboot root"
export HEARTH_ROOT=$G/c02-reboot HEARTH_POOL=hearthc02reboot
t0=$(date +%s); out=$("$HH" machine stop keeper 2>&1); echo "stop 1 ($(( $(date +%s) - t0 )) s): $out"
sleep 1; echo "stop 2: $("$HH" machine stop keeper 2>&1)"
"$HH" machine show keeper | jq -c .power
"$HH" machine delete keeper && drop "$HEARTH_ROOT" "$HEARTH_POOL" $G/c02-reboot.img
rm -rf -- $G/c02-certs $G/c02-expected-marker
echo "== C02 kill root"
drop $G/c02-kill hearthc02kill $G/c02-kill.img
echo "== left"
zpool list -H -o name; ls $G; ip -br link | grep -E '^hth' || echo "no hth taps"; nft list tables | grep hearth || echo "no hearth nft tables"
pgrep -a -f '^/firecracker|qemu-system' || echo "no VMM or appliance processes"
