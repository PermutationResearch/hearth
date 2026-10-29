#!/bin/bash
# Command-level check of a restore that keeps the old disk: clone the target
# checkpoint, promote the clone, swap names. A throwaway file-backed pool,
# destroyed at the end. Run as root in a VM with OpenZFS.
set -uo pipefail
P=hcswap$$
F=/var/tmp/$P.img
M=$P/machines/m-test
K=$P/kept/m-test
say() { printf '\n## %s\n' "$*"; }
run() { printf '$ %s\n' "$*"; "$@" 2>&1; echo "(exit $?)"; }
mark() { # write a marker at the start of the zvol
  udevadm settle; printf '%-16s' "$2" | dd of=/dev/zvol/$1 bs=16 count=1 conv=notrunc,fsync status=none
}
read_mark() { udevadm settle; dd if=/dev/zvol/$1 bs=16 count=1 status=none | tr -d ' '; echo; }
snaps() { zfs list -H -t snapshot,bookmark -r -o name,guid,createtxg -s createtxg "$P/machines" "$P/kept" 2>/dev/null; }
origin() { for d in $(zfs list -H -o name -t volume -r "$P"); do echo "$d origin=$(zfs get -H -o value origin "$d")"; done; }
trap 'zpool destroy -f $P 2>/dev/null; rm -f $F' EXIT

zfs version | head -2
truncate -s 512M "$F"
zpool create -O mountpoint=none "$P" "$F"
zfs create "$P/machines"; zfs create "$P/kept"; zfs create "$K"
zfs create -s -V 64M "$M"

say "history: hourly-1, checkpoint A, bookmark, checkpoint B, hourly-2, then the live head"
mark $M base;  zfs snapshot $M@hourly-1
mark $M A;     zfs snapshot -o hearth:checkpoint-consistency=crash $M@checkpoint-aaaa
zfs bookmark $M@checkpoint-aaaa $M#bm-a
mark $M B;     zfs snapshot -o hearth:checkpoint-consistency=crash $M@checkpoint-bbbb
mark $M B2;    zfs snapshot $M@hourly-2
mark $M head
snaps; echo "head reads: $(read_mark $M)"
GA=$(zfs get -H -o value guid $M@checkpoint-aaaa)

say "restore to A, keeping the old disk: snapshot the head, clone A, promote, swap"
run zfs snapshot -o hearth:checkpoint-consistency=stopped $M@checkpoint-pre1
run zfs clone $M@checkpoint-aaaa $P/machines/m-test.restoring
run zfs promote $P/machines/m-test.restoring
run zfs rename $M $K/r1
run zfs rename $P/machines/m-test.restoring $M
snaps; origin
echo "machine reads: $(read_mark $M) (want A)"
echo "kept reads:    $(read_mark $K/r1) (want head)"
echo "A guid kept across promote: $([ "$(zfs get -H -o value guid $M@checkpoint-aaaa)" = "$GA" ] && echo yes || echo NO)"
echo "A consistency property: $(zfs get -H -o value hearth:checkpoint-consistency $M@checkpoint-aaaa)"

say "the machine writes after the restore"
mark $M after1

say "a plain destroy of A (origin of the kept disk) is refused"
run zfs destroy $M@checkpoint-aaaa

say "restore to B, which now lives on the kept disk"
run zfs snapshot -o hearth:checkpoint-consistency=stopped $M@checkpoint-pre2
run zfs clone $K/r1@checkpoint-bbbb $P/machines/m-test.restoring
run zfs promote $P/machines/m-test.restoring
run zfs rename $M $K/r2
run zfs rename $P/machines/m-test.restoring $M
snaps; origin
echo "machine reads: $(read_mark $M) (want B)"
echo "r1 reads: $(read_mark $K/r1) (want head)  r2 reads: $(read_mark $K/r2) (want after1)"

say "undo: restore to pre1 (the head before the first restore), on r1"
run zfs snapshot -o hearth:checkpoint-consistency=stopped $M@checkpoint-pre3
run zfs clone $K/r1@checkpoint-pre1 $P/machines/m-test.restoring
run zfs promote $P/machines/m-test.restoring
run zfs rename $M $K/r3
run zfs rename $P/machines/m-test.restoring $M
snaps; origin
echo "machine reads: $(read_mark $M) (want head)"

say "destroying the machine's whole family: today's delete (destroy -r of the machine) first"
run zfs destroy -r $M
say "kept disks first, newest first, then the machine"
for k in $(zfs list -H -o name -t volume -r $K -s createtxg | tac); do run zfs destroy -r "$k"; done
run zfs destroy -r $M
zfs list -H -t all -r $P
