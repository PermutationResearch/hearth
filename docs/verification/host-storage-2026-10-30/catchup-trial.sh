#!/usr/bin/env bash
# Real-stack trial of catch_up_volume (0195d39) on hearthtest: one machine whose
# volume is reset to ZFS defaults before every start, idle and under CPU load.
# Each round: start result, properties after, SSH, and whether the jail's staged
# rootfs node has the live zvol's major:minor.
# Run as root: sudo bash catchup-trial.sh <hearth-host> <fs-worker> <helper.py> <kernel> <rootfs.squashfs>
set -uo pipefail
HHBIN=$1 WORKER=$2 HELPER=$3 KERNEL=$4 SQUASH=$5
IDLE=${IDLE:-6} LOADED=${LOADED:-6}
[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 2; }
TOKEN=$(python3 -c 'import secrets; print(secrets.token_hex(6))')
ROOT=/var/lib/hhct-$TOKEN POOL=hhct$TOKEN POOL_FILE=/var/lib/hhct-$TOKEN.img
CERTS=$(mktemp -d)
set -a; . /etc/hearth/host.env; set +a
export HEARTH_FILESYSTEM_WORKER=$WORKER HEARTH_FILESYSTEM_RUNNER=$HELPER
hh() { "$HHBIN" --root "$ROOT" --pool "$POOL" "$@"; }
LOADERS=()
unload() { for p in "${LOADERS[@]:-}"; do [ -n "$p" ] && kill "$p" 2>/dev/null; done; LOADERS=(); }
cleanup() {
  echo; echo "== cleanup"
  unload
  hh machine stop beta >/dev/null 2>&1; hh machine delete beta >/dev/null 2>&1
  zpool destroy "$POOL" 2>/dev/null && echo "pool destroyed"
  rm -f -- "$POOL_FILE"; rm -rf -- "$ROOT" "$CERTS"
}
trap cleanup EXIT

mkdir "$ROOT"; truncate -s 6G "$POOL_FILE"; zpool create "$POOL" "$POOL_FILE"
ssh-keygen -q -t ed25519 -N '' -C hhct-ca -f "$CERTS/ca"
ssh-keygen -q -t ed25519 -N '' -f "$CERTS/beta"
cert_ssh() {
  ssh-keygen -q -s "$CERTS/ca" -I beta -n beta.alice -V -1m:+4m "$CERTS/beta.pub"
  local ip; ip=$(hh machine show beta | jq -r .guest_ip)
  ssh -i "$CERTS/beta" -o CertificateFile="$CERTS/beta-cert.pub" -o IdentitiesOnly=yes \
    -o UserKnownHostsFile="$ROOT/machines/beta/known_hosts" -o StrictHostKeyChecking=yes \
    -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR "alice@$ip" "$1"
}
wait_ssh() { for _ in $(seq 1 45); do cert_ssh true 2>/dev/null && return 0; sleep 2; done; return 1; }
props() { zfs get -H -o value volmode,compression "$POOL/machines/beta" | tr '\n' ' '; }
live_mm() { stat -L -c %t:%T "/dev/zvol/$POOL/machines/beta" 2>/dev/null || echo -; }
jail_mm() {
  local f; f=$(find "$HEARTH_JAIL_BASE" -name rootfs -type b -newer "$ROOT/round-mark" 2>/dev/null | head -1)
  [ -n "$f" ] && stat -c %t:%T "$f" || echo -
}

hh image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 >/dev/null || exit 1
hh machine create beta --image ubuntu --vcpus 1 --mem-mib 512 --user-ca "$CERTS/ca.pub" >/dev/null || exit 1
echo "created: $(props)"

ok=0 failed=0 mismatch=0 nossh=0 notcaught=0
round() { # round <n> <label>
  hh machine stop beta >/dev/null 2>&1
  zfs set volmode=default compression=off "$POOL/machines/beta"
  # Let the default-mode device settle so the start's catch-up is what changes it.
  for _ in $(seq 1 50); do [ "$(live_mm)" != - ] && break; sleep 0.1; done; sleep 1
  touch "$ROOT/round-mark"
  local t0=$EPOCHREALTIME res
  res=$(jq -nc '{op:"start",name:"beta",accounts:[{name:"alice",uid:2000}]}' | hh rpc | jq -c '{ok, error: .error}')
  local secs; secs=$(awk -v a="$EPOCHREALTIME" -v b="$t0" 'BEGIN{printf "%.1f", a-b}')
  local p; p=$(props)
  local jm lm; jm=$(jail_mm); lm=$(live_mm)
  local s=no; wait_ssh && s=yes
  echo "round $1 ($2): start=$res ${secs}s props=[$p] jail=$jm live=$lm ssh=$s"
  case $res in *'"ok":true'*) ok=$((ok+1));; *) failed=$((failed+1));; esac
  [ "$p" != "dev lz4 " ] && notcaught=$((notcaught+1))
  [ "$jm" != - ] && [ "$jm" != "$lm" ] && mismatch=$((mismatch+1))
  [ $s = no ] && nossh=$((nossh+1))
}

echo; echo "== $IDLE idle rounds"
for i in $(seq 1 "$IDLE"); do round "$i" idle; done
echo; echo "== $LOADED rounds under load (4 busy loops + fsync writer)"
for _ in 1 2 3 4; do sh -c 'while :; do :; done' & LOADERS+=($!); done
sh -c "while :; do dd if=/dev/zero of=$ROOT/load bs=1M count=128 conv=fsync status=none; done" & LOADERS+=($!)
for i in $(seq 1 "$LOADED"); do round "$i" load; done
unload

echo
echo "summary: starts ok=$ok failed=$failed props_not_caught_up=$notcaught jail_node_mismatch=$mismatch no_ssh=$nossh"
