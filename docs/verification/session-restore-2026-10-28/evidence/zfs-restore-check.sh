#!/bin/bash
# Command-level check of hearth-host's restore on real OpenZFS, in a throwaway file-backed pool.
set -u
P=hrrestore$$; IMG=/var/tmp/$P.img; D=$P/machines/m1; ID=0123456789abcdef0123456789abcdef
S=$D@checkpoint-$ID
cleanup() { sudo zpool destroy -f $P 2>/dev/null; sudo rm -f $IMG; }
trap cleanup EXIT
run() { echo "\$ $*"; sudo "$@"; echo "[exit $?]"; }
mark() { printf '%-16s' "$1" | sudo dd of=/dev/zvol/$D bs=16 count=1 conv=notrunc,fsync status=none; }
readmark() { sudo dd if=/dev/zvol/$D bs=16 count=1 status=none; echo; }
truncate -s 512M $IMG
sudo zpool create $P $IMG && sudo zfs create $P/machines && sudo zfs create -V 64M $D && sudo udevadm settle
for _ in $(seq 50); do [ -e /dev/zvol/$D ] && break; sleep 0.2; done
mark A-at-checkpoint
run zfs snapshot -o hearth:checkpoint-consistency=stopped $S
run zfs get -Hp -o property,value guid,createtxg,creation,hearth:checkpoint-consistency $S
run zfs get -Hp -o value volsize $S
run zfs get -Hp -o value volsize $D
mark B-after
run zfs snapshot -r $P/machines@hearth-auto-hourly-1
run zfs bookmark $D@hearth-auto-hourly-1 $D#hourly-1
run zfs snapshot -o hearth:checkpoint-consistency=crash $D@checkpoint-fedcba9876543210fedcba9876543210
mark C-latest
echo "== before"; run zfs list -H -t snapshot,bookmark -d 1 -s createtxg -o name $D
echo "marker: $(readmark)"
run zfs rollback -r $S
echo "== after"; run zfs list -H -t snapshot,bookmark -d 1 -s createtxg -o name $D
echo "marker after rollback: $(readmark)"
echo "== retry"; run zfs rollback -r $S
echo "== resize after a checkpoint"
run zfs set volsize=128M $D
run zfs get -Hp -o value volsize $S
run zfs get -Hp -o value volsize $D
echo "== a newer snapshot with a clone"
run zfs snapshot $D@clone-m2
run zfs clone $D@clone-m2 $P/machines/m2
run zfs rollback -r $S
echo "== a missing snapshot"
run zfs get -Hp -o property,value guid $D@checkpoint-ffffffffffffffffffffffffffffffff
