#!/usr/bin/env bash
# When does a write a RUNNING guest synced reach a ZFS snapshot of its
# volume? Write and sync a file in the guest, then take bare snapshots at fixed
# offsets after the sync returned, with and without `blockdev --flushbufs` on
# the volume's device first; mount each read-only through a clone and look for
# the file. Also prints how Firecracker opened the disk and what cache mode the
# guest sees.
# Run as root: sudo bash cp-timeline.sh <hearth-host> <fs-worker> <helper.py> <kernel> <rootfs.squashfs>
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
home=/home/alice
dev=$(readlink -f "/dev/zvol/$POOL/machines/alpha")
echo "volume device: $dev ($(stat -c '%t:%T' "$dev"))"
echo "guest sees vda cache as: $(cert_ssh alpha 'cat /sys/block/vda/queue/write_cache; cat /sys/block/vda/queue/fua 2>/dev/null')"
for pid in $(pgrep -f firecracker); do
  for fd in /proc/$pid/fd/*; do
    t=$(readlink "$fd")
    case "$t" in *zd*|*zvol*|*rootfs*|/dev/*) echo "firecracker $pid fd $(basename "$fd") -> $t flags $(awk '/^flags/{print $2}' /proc/$pid/fdinfo/$(basename "$fd"))";; esac
  done
done
echo "host dirty_expire_centisecs=$(cat /proc/sys/vm/dirty_expire_centisecs) zvol_request_sync=$(cat /sys/module/zfs/parameters/zvol_request_sync 2>/dev/null)"
# timeline <label> <flush?>: write and sync a file, then snapshot at these
# offsets after sync returned, flushing the device first when asked.
timeline() {
  local label=$1 flush=$2 offsets="0 0.25 0.5 1 2 4 8"
  cert_ssh alpha "echo $label > ~/$label; sync"
  local t0=$EPOCHREALTIME
  for d in $offsets; do
    python3 -c "import time; time.sleep(max(0, $t0 + $d - time.time()))"
    [ "$flush" = yes ] && blockdev --flushbufs "$dev"
    zfs snapshot "$POOL/machines/alpha@$label-$d"
  done
  local line="$label (flush=$flush):"
  for d in $offsets; do line="$line +${d}s=$(look "$POOL/machines/alpha@$label-$d" "$home/$label" | sed 's/MISSING/-/')"; done
  echo "$line"
}
for r in 1 2; do timeline bare$r no; timeline flushed$r yes; done
