#!/usr/bin/env bash
# Real ZFS: the usage report's pool_available_bytes against `zfs get available`.
# Run as root: sudo bash pool-usage-trial.sh <hearth-host> <fs-worker> <helper.py> <kernel> <rootfs.squashfs>
set -uo pipefail
HHBIN=$1 WORKER=$2 HELPER=$3 KERNEL=$4 SQUASH=$5
TOKEN=$(python3 -c 'import secrets; print(secrets.token_hex(6))')
ROOT=/var/lib/hhpu-$TOKEN POOL=hhpu$TOKEN POOL_FILE=/var/lib/hhpu-$TOKEN.img
set -a; . /etc/hearth/host.env; set +a
export HEARTH_FILESYSTEM_WORKER=$WORKER HEARTH_FILESYSTEM_RUNNER=$HELPER
hh() { "$HHBIN" --root "$ROOT" --pool "$POOL" "$@"; }
trap 'hh machine delete alpha >/dev/null 2>&1; zpool destroy "$POOL" 2>/dev/null && echo "pool destroyed"; rm -rf -- "$POOL_FILE" "$ROOT"' EXIT
mkdir "$ROOT"; truncate -s 4G "$POOL_FILE"; zpool create "$POOL" "$POOL_FILE"
echo "no machines: $(echo '{"op":"usage"}' | hh rpc | jq -c '.result | {pool_available_bytes, machines}')"
hh image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 >/dev/null || exit 1
hh machine create alpha --image ubuntu --vcpus 1 --mem-mib 512 >/dev/null || exit 1
report=$(echo '{"op":"usage"}' | hh rpc)
zfs_says=$(zfs get -Hp -o value available "$POOL")
reported=$(jq -r '.result.pool_available_bytes' <<<"$report")
echo "one machine: report pool_available_bytes=$reported zfs get available=$zfs_says machines=$(jq -c '[.result.machines[] | {name, disk_used_bytes}]' <<<"$report")"
[ "$reported" = "$zfs_says" ] && echo "MATCH" || echo "MISMATCH"
