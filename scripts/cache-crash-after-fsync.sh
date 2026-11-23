#!/usr/bin/env bash
# Crash-after-guest-fsync: does a guest write that `fsync` returned for survive
# a host power loss? Run phase `prepare` on the host, force-stop the host (a
# VM reset, or a physical power cut), then phase `check` on the same host.
#
#   sudo scripts/cache-crash-after-fsync.sh --phase prepare --dir /var/lib/hearth-crash \
#     --kernel ~/fc/vmlinux --rootfs-squashfs ~/fc/ubuntu-24.04.squashfs --commit <sha>
#   # hard-reset the machine here (limactl stop --force <vm>, or pull the plug)
#   sudo scripts/cache-crash-after-fsync.sh --phase check --dir /var/lib/hearth-crash
#
# This is the proof that pairs with scripts/latency-cache.sh: a measurement
# shows what `Writeback` costs, this shows what `Unsafe` can lose. The default
# stays `Unsafe` until both exist.
#
# `prepare` leaves its pool, state root and machine in place on purpose; it
# does not install the e2e cleanup trap. `check` reads them, snapshots the
# machine's volume without any flush (the point: the host is dead), clones it,
# mounts the clone to replay ext4's journal, and reports whether the marker
# file is there.
set -euo pipefail

PHASE="" DIR="" KERNEL="" SQUASH="" COMMIT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --phase) PHASE="$2"; shift 2 ;;
    --dir) DIR="$2"; shift 2 ;;
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --commit) COMMIT="$2"; shift 2 ;;
    *) sed -n '2,22p' "$0"; exit 2 ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "cache-crash: run as root" >&2; exit 2; }
[ -n "$DIR" ] || { echo "cache-crash: --dir is required" >&2; exit 2; }
STATE="$DIR/state.json"
MARKER_FILE="/home/alice/crash-after-fsync"
MARKER_TEXT="hearth-crash-$COMMIT"

prepare() {
  [ -n "$KERNEL" ] && [ -n "$SQUASH" ] || {
    echo "cache-crash: --kernel and --rootfs-squashfs are required for prepare" >&2; exit 2; }
  mkdir -p "$DIR"
  # The e2e library picks its own pool/state identities and tools; it is the
  # same path the latency matrix uses, so this is not a second harness.
  WORK=$(mktemp -d)
  printf '%s' "sk-hearth-crash-$(head -c 8 /dev/urandom | od -An -tx1 | tr -d ' \n')" > "$WORK/model.key"
  chmod 600 "$WORK/model.key"
  source "$(dirname "$0")/lib/e2e.sh"
  ALICE_ID=08a8684b-db88-4b73-90a9-3cd1661f5466
  e2e_setup_host "$KERNEL" "$SQUASH"
  e2e_start_dex "alice:$ALICE_ID"
  E2E_EXTRA_CONFIG="default_model = \"chat\"
[[models]]
name = \"chat\"
kind = \"openai-compatible\"
base_url = \"http://127.0.0.1:9177/v1\"
model = \"scripted\"
key_file = \"$WORK/model.key\"
input_usd_per_mtok = 3.0
output_usd_per_mtok = 15.0" e2e_start_control "$ALICE_ID" "$E2E_HH"
  e2e_enroll_host
  ALICE="$WORK/alice"
  as_alice() { XDG_CONFIG_HOME="$ALICE" "$HEARTH" "$@"; }
  e2e_login "$ALICE" alice@example.test >/dev/null
  as_alice team create acme Acme >/dev/null
  e2e_in_browser "$ALICE" machine create "acme/crash" --image ubuntu --mem-mib 512 >/dev/null
  as_alice machine start "acme/crash" >/dev/null
  as_alice config ssh >/dev/null
  CFG="$ALICE/hearth/ssh_config"
  # Write and fsync in the guest, then say so once `fsync` returned.
  XDG_CONFIG_HOME="$ALICE" ssh -F "$CFG" -o BatchMode=yes -o ConnectTimeout=60 \
    "crash.acme.hearth" python3 - "$MARKER_FILE" "$MARKER_TEXT" <<'PY'
import os, sys
path, text = sys.argv[1], sys.argv[2]
payload = (text + "\n").encode() * 4096  # 4 KiB-aligned, larger than one page
fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
os.write(fd, payload)
os.fsync(fd)
os.close(fd)
print("fsynced", len(payload))
PY
  id=$(as_alice machine show "acme/crash" | jq -r .id | tr -d - | cut -c1-12)
  cat > "$STATE" <<EOF
{"pool":"$E2E_HPOOL","state_root":"$E2E_HROOT","pool_file":"$E2E_HPOOL_FILE",
 "host_machine":"m-$id","guest_file":"$MARKER_FILE","marker":"$MARKER_TEXT",
 "commit":"$COMMIT","prepared_at":"$(date -Is)"}
EOF
  sync
  echo "prepared: $STATE" >&2
  echo "now force-stop the host (no clean shutdown), restart it, then run --phase check" >&2
}

check() {
  [ -f "$STATE" ] || { echo "cache-crash: $STATE is missing; run prepare first" >&2; exit 2; }
  pool=$(jq -r .pool "$STATE")
  root=$(jq -r .state_root "$STATE")
  file=$(jq -r .guest_file "$STATE")
  marker=$(jq -r .marker "$STATE")
  machine=$(jq -r .host_machine "$STATE")
  pool_file=$(jq -r .pool_file "$STATE")
  # The pool is file-backed inside this host's disk; import it after the reset.
  if ! zpool list -H -o name "$pool" >/dev/null 2>&1; then
    zpool import -d "$(dirname "$pool_file")" -f "$pool"
  fi
  verify="verify-crash-$$"
  zfs snapshot "$pool/machines/$machine@crash-check"
  zfs clone "$pool/machines/$machine@crash-check" "$pool/$verify"
  trap 'zfs destroy -r "$pool/$verify" 2>/dev/null || true; zfs destroy "$pool/machines/$machine@crash-check" 2>/dev/null || true' EXIT
  zfs set volmode=dev "$pool/$verify"
  mountpoint=$(mktemp -d)
  mount -o rw "/dev/zvol/$pool/$verify" "$mountpoint"
  if [ -f "$mountpoint$file" ]; then
    if grep -q "$marker" "$mountpoint$file"; then
      echo "PRESENT: the guest-synced file survived the host reset ($file)" | tee "$DIR/result.txt"
    else
      echo "PRESENT BUT STALE: $file is there without the marker" | tee "$DIR/result.txt"
    fi
  else
    echo "MISSING: the guest-synced file did not reach the disk ($file)" | tee "$DIR/result.txt"
  fi
  umount "$mountpoint"
  rmdir "$mountpoint"
}

case "$PHASE" in
  prepare) prepare ;;
  check) check ;;
  *) echo "cache-crash: --phase must be prepare or check" >&2; exit 2 ;;
esac
