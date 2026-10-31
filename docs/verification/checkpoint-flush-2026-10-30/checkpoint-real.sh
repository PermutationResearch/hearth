#!/usr/bin/env bash
# Real-stack checkpoint flush on hearthtest: in a RUNNING machine, write and
# sync a file, then take (a) a bare `zfs snapshot`, which is what a checkpoint
# of a running machine was before the flush, and (b) a real checkpoint through
# this tree's `hearth-host`. Mount each read-only through a clone and look for
# the file.
# Run as root: sudo bash checkpoint-real.sh <hearth-host> <fs-worker> <helper.py> <kernel> <rootfs.squashfs>
set -uo pipefail
HHBIN=$1 WORKER=$2 HELPER=$3 KERNEL=$4 SQUASH=$5
ROUNDS=${ROUNDS:-3}
[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 2; }
TOKEN=$(python3 -c 'import secrets; print(secrets.token_hex(6))')
ROOT=/var/lib/hhcp-$TOKEN POOL=hhcp$TOKEN POOL_FILE=/var/lib/hhcp-$TOKEN.img
CERTS=$(mktemp -d) MNT=$(mktemp -d)
set -a; . /etc/hearth/host.env; set +a
export HEARTH_FILESYSTEM_WORKER=$WORKER HEARTH_FILESYSTEM_RUNNER=$HELPER
hh() { "$HHBIN" --root "$ROOT" --pool "$POOL" "$@"; }
cleanup() {
  echo; echo "== cleanup"
  umount "$MNT" 2>/dev/null
  hh machine stop alpha >/dev/null 2>&1; hh machine delete alpha >/dev/null 2>&1
  zpool destroy "$POOL" 2>/dev/null && echo "pool destroyed"
  rm -f -- "$POOL_FILE"; rm -rf -- "$ROOT" "$CERTS"; rmdir "$MNT"
}
trap cleanup EXIT
mkdir "$ROOT"; truncate -s 6G "$POOL_FILE"; zpool create "$POOL" "$POOL_FILE"
ssh-keygen -q -t ed25519 -N '' -C hhcp-ca -f "$CERTS/ca"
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
# look <snapshot> <path in the guest>: the file's content in that snapshot, read
# from a read-only mount of a clone of it (mounting replays ext4's journal).
look() {
  local clone=$POOL/look
  zfs clone -o volmode=dev "$1" "$clone" || { echo "clone failed"; return; }
  udevadm settle
  for _ in $(seq 1 50); do [ -b "/dev/zvol/$clone" ] && break; sleep 0.1; done
  if mount -o ro "/dev/zvol/$clone" "$MNT" 2>/tmp/hhcp-mount.err; then
    if [ -n "${DIAG:-}" ]; then
      echo "[fs: $(blkid -o value -s TYPE "/dev/zvol/$clone"); top: $(ls "$MNT" | tr '\n' ' '); home: $(ls -a "$MNT/home" 2>&1 | tr '\n' ' '); alice: $(ls -a "$MNT/home/alice" 2>&1 | tr '\n' ' ')]"
    fi
    cat "$MNT$2" 2>/dev/null || echo MISSING
    umount "$MNT"
  else
    echo "mount failed: $(cat /tmp/hhcp-mount.err)"
  fi
  zfs destroy "$clone"
}

hh image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2 >/dev/null || exit 1
hh machine create alpha --image ubuntu --vcpus 1 --mem-mib 512 --user-ca "$CERTS/ca.pub" >/dev/null || exit 1
echo "start alpha: $(start alpha)"; wait_ssh alpha || { echo "alpha never answered"; exit 1; }
home=$(cert_ssh alpha 'echo $HOME')
echo "alice's home in the guest: $home"
echo "guest root: $(cert_ssh alpha 'findmnt -n -o SOURCE,FSTYPE,OPTIONS /; findmnt -n -o SOURCE,FSTYPE $HOME')"
if [ -n "${DIAG:-}" ]; then
  cert_ssh alpha 'echo old > ~/old-file; sync'
  echo "wrote and synced ~/old-file; waiting 40 s for host writeback"; sleep 40
  zfs snapshot "$POOL/machines/alpha@settled"
  DIAG=1; echo "settled bare snapshot has ~/old-file: $(look "$POOL/machines/alpha@settled" "$home/old-file")"
fi

for r in $(seq 1 "$ROUNDS"); do
  echo; echo "== round $r"
  cert_ssh alpha "echo round-$r > ~/fresh-$r; sync"
  t0=$EPOCHREALTIME
  zfs snapshot "$POOL/machines/alpha@bare-$r"
  id=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
  taken=$(jq -nc --arg id "$id" '{op:"checkpoint",name:"alpha",id:$id}' | hh rpc | jq -c '[.. | .consistency? | strings][0] as $c | {ok, consistency: $c, error}')
  t1=$EPOCHREALTIME
  echo "bare snapshot then checkpoint, $(python3 -c "print(round($t1-$t0,2))") s after the sync returned: $taken; alpha power: $(hh machine show alpha | jq -c .power)"
  echo "bare snapshot (no flush) has ~/fresh-$r: $(look "$POOL/machines/alpha@bare-$r" "$home/fresh-$r")"
  echo "checkpoint (flushed) has ~/fresh-$r:     $(look "$POOL/machines/alpha@checkpoint-$id" "$home/fresh-$r")"
done
