#!/bin/bash
# Command-level check of hearth-host's checkpoint list and release on real
# OpenZFS, in a throwaway file-backed pool.
set -u
P=hrrelease$$; IMG=/var/tmp/$P.img; D=$P/machines/m1
A=$D@checkpoint-0123456789abcdef0123456789abcdef
B=$D@checkpoint-fedcba9876543210fedcba9876543210
C=$D@checkpoint-00000000000000000000000000000000
cleanup() { sudo zfs release -r keep $C 2>/dev/null; sudo zpool destroy -f $P 2>/dev/null; sudo rm -f $IMG; }
trap cleanup EXIT
run() { echo "\$ $*"; sudo "$@"; echo "[exit $?]"; }
truncate -s 512M $IMG
sudo zpool create $P $IMG && sudo zfs create $P/machines && sudo zfs create -s -V 64M $D && sudo udevadm settle
zfs version | head -1
run zfs snapshot -o hearth:checkpoint-consistency=crash $A
run zfs snapshot -r $P/machines@hearth-auto-hourly-1
run zfs bookmark $D@hearth-auto-hourly-1 $D#hourly-1
run zfs snapshot -o hearth:checkpoint-consistency=crash $B
run zfs snapshot -o hearth:checkpoint-consistency=stopped $C
echo "== the disk's snapshots and bookmarks, oldest first (the host keeps @checkpoint-<32 hex>)"
run zfs list -H -t snapshot,bookmark -d 1 -s createtxg -o name $D
run zfs get -Hp -o property,value guid,createtxg,creation,hearth:checkpoint-consistency $A
echo "== release A: a plain destroy of that one snapshot"
run zfs destroy $A
run zfs list -H -t snapshot,bookmark -d 1 -s createtxg -o name $D
echo "== a retry first reads the snapshot: it is gone"
run zfs get -Hp -o property,value guid,createtxg,creation,hearth:checkpoint-consistency $A
echo "== B has a clone: its release is refused and B stays"
run zfs clone $B $P/machines/m2
run zfs destroy $B
echo "== C is held: its release is refused and C stays"
run zfs hold keep $C
run zfs destroy $C
run zfs list -H -t snapshot,bookmark -d 1 -s createtxg -o name $D
