#!/usr/bin/env bash
# Real-stack trial clone (docs/plans/machine-aware-tools.md, slice 2) on hearthtest:
# copy a RUNNING machine, boot the copy, write in it, and show the source never
# sees the write; delete the copy and show no volume or snapshot remains.
# Run as root: sudo bash trial-real.sh <hearth-host> <fs-worker> <helper.py> <kernel> <rootfs.squashfs>
set -uo pipefail
HHBIN=$1 WORKER=$2 HELPER=$3 KERNEL=$4 SQUASH=$5
ROUNDS=${ROUNDS:-3}
[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 2; }
TOKEN=$(python3 -c 'import secrets; print(secrets.token_hex(6))')
ROOT=/var/lib/hhtr-$TOKEN POOL=hhtr$TOKEN POOL_FILE=/var/lib/hhtr-$TOKEN.img
CERTS=$(mktemp -d)
set -a; . /etc/hearth/host.env; set +a
export HEARTH_FILESYSTEM_WORKER=$WORKER HEARTH_FILESYSTEM_RUNNER=$HELPER
hh() { "$HHBIN" --root "$ROOT" --pool "$POOL" "$@"; }
cleanup() {
  echo; echo "== cleanup"
  for m in trial alpha; do hh machine stop "$m" >/dev/null 2>&1; hh machine delete "$m" >/dev/null 2>&1; done
  zpool destroy "$POOL" 2>/dev/null && echo "pool destroyed"
  rm -f -- "$POOL_FILE"; rm -rf -- "$ROOT" "$CERTS"
}
trap cleanup EXIT
mkdir "$ROOT"; truncate -s 6G "$POOL_FILE"; zpool create "$POOL" "$POOL_FILE"
ssh-keygen -q -t ed25519 -N '' -C hhtr-ca -f "$CERTS/ca"
cert_ssh() { # cert_ssh <machine> <command>
  [ -f "$CERTS/$1" ] || ssh-keygen -q -t ed25519 -N '' -f "$CERTS/$1"
  ssh-keygen -q -s "$CERTS/ca" -I "$1" -n "$1.alice" -V -1m:+4m "$CERTS/$1.pub"
  local ip; ip=$(hh machine show "$1" | jq -r .guest_ip)
  ssh -i "$CERTS/$1" -o CertificateFile="$CERTS/$1-cert.pub" -o IdentitiesOnly=yes \
    -o UserKnownHostsFile="$ROOT/machines/$1/known_hosts" -o StrictHostKeyChecking=yes \
    -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR "alice@$ip" "$2"
}
start() { jq -nc --arg name "$1" '{op:"start",name:$name,accounts:[{name:"alice",uid:2000}]}' | hh rpc | jq -c '{ok, error: .error}'; }
wait_ssh() { for _ in $(seq 1 60); do cert_ssh "$1" true 2>/dev/null && return 0; sleep 1; done; return 1; }
snap() { zfs get -H -o value hearth:checkpoint-consistency "$POOL/machines/alpha@clone-trial" 2>/dev/null || echo absent; }

hh image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 >/dev/null || exit 1
hh machine create alpha --image ubuntu --vcpus 1 --mem-mib 512 --user-ca "$CERTS/ca.pub" >/dev/null || exit 1
echo "start alpha: $(start alpha)"; wait_ssh alpha || { echo "alpha never answered"; exit 1; }
cert_ssh alpha 'echo from-source > ~/source-file; sync'
ca=$(cat "$CERTS/ca.pub")

for r in $(seq 1 "$ROUNDS"); do
  echo; echo "== round $r"
  # Written and synced in the source right before the copy is taken.
  cert_ssh alpha "echo round-$r > ~/fresh-$r; sync"
  t0=$EPOCHREALTIME
  made=$(jq -nc --arg ca "$ca" '{op:"trial_clone",source:"alpha",target:"trial",cert_access:{user_ca:$ca}}' | hh rpc | jq -c '{ok, error: .error}')
  t1=$EPOCHREALTIME
  echo "trial_clone of running alpha: $made in $(python3 -c "print(round($t1-$t0,2))") s; snapshot consistency: $(snap); alpha running: $(hh machine show alpha | jq -r .state)"
  echo "start trial: $(start trial)"
  wait_ssh trial || { echo "trial never answered"; exit 1; }
  t2=$EPOCHREALTIME
  echo "copy answered SSH $(python3 -c "print(round($t2-$t1,2))") s after the clone returned (start + boot + sshd)"
  echo "copy sees the source's file: $(cert_ssh trial 'cat ~/source-file' 2>&1)"
  echo "copy sees the file synced just before the copy: $(cert_ssh trial "cat ~/fresh-$r" 2>&1)"
  cert_ssh trial 'echo from-trial > ~/trial-file; sync'
  echo "copy wrote ~/trial-file: $(cert_ssh trial 'cat ~/trial-file')"
  echo "source has ~/trial-file: $(cert_ssh alpha 'test -e ~/trial-file && echo YES || echo no')"
  hh machine stop trial >/dev/null; hh machine delete trial >/dev/null && echo "trial deleted"
  echo "after delete: snapshot $(snap); volume $(zfs list -H -o name "$POOL/machines/trial" 2>/dev/null || echo absent); alpha answers: $(cert_ssh alpha 'cat ~/source-file')"
done
