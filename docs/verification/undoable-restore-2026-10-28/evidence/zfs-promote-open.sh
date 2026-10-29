#!/bin/bash
# Can a zvol held open (as a running VMM holds its disk) be promoted, and its
# kept origin destroyed afterwards? Throwaway pool, destroyed at the end.
set -uo pipefail
P=hcopen$$; F=/var/tmp/$P.img
trap 'kill $holder 2>/dev/null; zpool destroy -f $P 2>/dev/null; rm -f $F' EXIT
run() { printf '$ %s\n' "$*"; "$@" 2>&1; echo "(exit $?)"; }
truncate -s 256M $F; zpool create -O mountpoint=none $P $F
zfs create $P/machines; zfs create -o mountpoint=none $P/kept; zfs create $P/kept/m
zfs create -s -V 32M $P/machines/m
zfs snapshot $P/machines/m@checkpoint-x
run zfs clone $P/machines/m@checkpoint-x $P/machines/m.restoring
run zfs rename $P/machines/m $P/kept/m/r1
run zfs rename $P/machines/m.restoring $P/machines/m
udevadm settle
# Hold the machine's zvol open for writing, as a VMM does.
( exec 3<>/dev/zvol/$P/machines/m; sleep 60 ) & holder=$!
sleep 1; echo "holder $holder has it open: $(ls -l /proc/$holder/fd 2>/dev/null | grep -c zd)"
run zfs promote $P/machines/m
run zfs destroy -r $P/kept/m/r1
printf 'still writable: '; dd if=/dev/zero of=/dev/zvol/$P/machines/m bs=4k count=1 conv=notrunc status=none && echo yes
zfs list -H -t all -r -o name,origin $P
