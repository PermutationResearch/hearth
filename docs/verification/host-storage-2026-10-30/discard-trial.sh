#!/usr/bin/env bash
# Throwaway real-stack trial for feat/host-storage-hardening on hearthtest.
# Run as root: sudo bash discard-trial.sh <hearth-host> <fs-worker> <kernel> <rootfs.squashfs>
# Owns a fresh state root, pool file and pool; removes them on exit.
set -uo pipefail
HHBIN=$1 WORKER=$2 KERNEL=$3 SQUASH=$4
[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 2; }
TOKEN=$(python3 -c 'import secrets; print(secrets.token_hex(6))')
ROOT=/var/lib/hhst-$TOKEN POOL=hhst$TOKEN POOL_FILE=/var/lib/hhst-$TOKEN.img
CERTS=$(mktemp -d)
set -a; . /etc/hearth/host.env; set +a
export HEARTH_FILESYSTEM_WORKER=$WORKER
export HEARTH_FILESYSTEM_RUNTIME=${HEARTH_FILESYSTEM_RUNTIME:-/etc/hearth/filesystem-runtime}
hh() { "$HHBIN" --root "$ROOT" --pool "$POOL" "$@"; }
step() { echo; echo "== $*"; }
cleanup() {
  step cleanup
  for m in alpha beta; do hh machine stop "$m" >/dev/null 2>&1; hh machine delete "$m" >/dev/null 2>&1; done
  zpool destroy "$POOL" 2>/dev/null && echo "pool destroyed"
  rm -f -- "$POOL_FILE"; rm -rf -- "$ROOT" "$CERTS"
  echo "cleanup done"
}
trap cleanup EXIT

mkdir "$ROOT"
truncate -s 6G "$POOL_FILE"
zpool create "$POOL" "$POOL_FILE"

ssh-keygen -q -t ed25519 -N '' -C hhst-ca -f "$CERTS/ca"
cert_ssh() { # cert_ssh <machine> <command>
  [ -f "$CERTS/$1" ] || ssh-keygen -q -t ed25519 -N '' -f "$CERTS/$1"
  ssh-keygen -q -s "$CERTS/ca" -I "$1" -n "$1.alice" -V -1m:+4m "$CERTS/$1.pub"
  local ip; ip=$(hh machine show "$1" | jq -r .guest_ip)
  ssh -i "$CERTS/$1" -o CertificateFile="$CERTS/$1-cert.pub" -o IdentitiesOnly=yes \
    -o UserKnownHostsFile="$ROOT/machines/$1/known_hosts" -o StrictHostKeyChecking=yes \
    -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR "alice@$ip" "$2"
}
start() { # start <machine> <discard 0|1>
  jq -nc --arg name "$1" '{op:"start",name:$name,accounts:[{name:"alice",uid:2000}]}' \
    | HEARTH_BLOCK_DISCARD=$2 hh rpc | jq -c '{ok, error: .error}'
}
props() { zfs get -H -o property,value volmode,compression,volblocksize "$1" | tr '\n' ' '; echo; }
referenced() { zfs get -Hp -o value referenced "$1"; }
wait_ssh() { for _ in $(seq 1 60); do cert_ssh "$1" true 2>/dev/null && return 0; sleep 2; done; echo "no ssh to $1"; return 1; }

step "image import (real zfs create with the new options)"
hh image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 >/dev/null || exit 1
props "$POOL/images/ubuntu"

step "create alpha and beta (real zfs clone with the new options)"
hh machine create alpha --image ubuntu --vcpus 1 --mem-mib 512 --user-ca "$CERTS/ca.pub" >/dev/null || exit 1
hh machine create beta --image ubuntu --vcpus 1 --mem-mib 512 --user-ca "$CERTS/ca.pub" >/dev/null || exit 1
props "$POOL/machines/alpha"
echo "host partition nodes for the pool's zvols: $(ls /dev/zvol/$POOL/machines/ 2>/dev/null | tr '\n' ' ')"

step "beta as an old volume: ZFS defaults, then start it (catch-up)"
zfs set volmode=default compression=off "$POOL/machines/beta"
props "$POOL/machines/beta"
start beta 0
props "$POOL/machines/beta"
wait_ssh beta && echo "beta answers over SSH after the catch-up"

step "alpha with discard on"
start alpha 1
jq -c '.drives[0], .entropy' "$ROOT/machines/alpha/vm.json" 2>/dev/null \
  || find "$HEARTH_JAIL_BASE" -path "*alpha*/root/vm.json" -exec jq -c '.drives[0], .entropy' {} \;
wait_ssh alpha || exit 1

for m in alpha beta; do
  step "$m: guest view, write 400 MiB, delete it"
  cert_ssh "$m" 'echo "discard_max_bytes=$(cat /sys/block/vda/queue/discard_max_bytes) rng=$(cat /sys/class/misc/hw_random/rng_available 2>/dev/null)"; findmnt -no OPTIONS /'
  base=$(referenced "$POOL/machines/$m")
  cert_ssh "$m" 'dd if=/dev/urandom of=$HOME/blob bs=1M count=400 status=none && sync'
  full=$(referenced "$POOL/machines/$m")
  cert_ssh "$m" 'rm $HOME/blob && sync'
  sleep 15; cert_ssh "$m" sync; sleep 5
  after=$(referenced "$POOL/machines/$m")
  echo "$m referenced MiB: before=$((base>>20)) written=$((full>>20)) deleted=$((after>>20))"
done
