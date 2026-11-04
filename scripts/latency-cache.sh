#!/usr/bin/env bash
# A/B one host's Firecracker drive cache, with the same image and the same
# method. Not a comparison between products, and not a reason to change the
# default by itself: pair a result with scripts/cache-crash-after-fsync.sh.
#
#   sudo scripts/latency-cache.sh --arm unsafe|writeback --iterations 20 \
#     --out /tmp/cache-unsafe --commit <sha> \
#     --kernel ~/fc/vmlinux --rootfs-squashfs ~/fc/ubuntu-24.04.squashfs
#
# The arm is applied through /etc/hearth/host.env, which the installed
# /usr/local/bin/hearth-host-env wrapper sources for both the harness and the
# control plane's forced command. The file is restored on exit. The measured
# operations are: cold start, 4 KiB and 1 MiB write+fsync medians, a 128 MiB
# sequential write, and a ZFS checkpoint.
#
# Requires: Linux, KVM, ZFS, Firecracker, passwordless sudo, the e2e tools
# (PostgreSQL, Dex, Node not needed here), release binaries in
# $CARGO_TARGET_DIR or ~/hearth-target, and HEARTH_E2E_HOST_BIN pointing at
# the env wrapper (the default below).
set -euo pipefail

ARM="" ITER=20 OUT="" COMMIT="" KERNEL="" SQUASH=""
HOST_ENV=/etc/hearth/host.env
WRAPPER=/usr/local/bin/hearth-host-env
while [ $# -gt 0 ]; do
  case "$1" in
    --arm) ARM="$2"; shift 2 ;;
    --iterations) ITER="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --commit) COMMIT="$2"; shift 2 ;;
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    *) sed -n '2,20p' "$0"; exit 2 ;;
  esac
done
case "$ARM" in
  unsafe|writeback) ;;
  *) echo "latency-cache: --arm must be unsafe or writeback" >&2; exit 2 ;;
esac
[ -n "$OUT" ] || { echo "latency-cache: --out is required" >&2; exit 2; }
[ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { echo "latency-cache: --kernel and --rootfs-squashfs are required" >&2; exit 2; }
[ -f "$HOST_ENV" ] || { echo "latency-cache: $HOST_ENV is missing" >&2; exit 2; }
[ -x "$WRAPPER" ] || { echo "latency-cache: $WRAPPER is missing; install the host wrapper" >&2; exit 2; }
sudo -n true || { echo "latency-cache: this needs passwordless sudo" >&2; exit 2; }

value=Unsafe
[ "$ARM" = writeback ] && value=Writeback
saved=$(mktemp)
sudo cp -- "$HOST_ENV" "$saved"
restore() {
  sudo cp -- "$saved" "$HOST_ENV"
  sudo rm -f -- "$saved"
}
trap restore EXIT

# Replace any earlier setting rather than appending a second one.
sudo sed -i '/^HEARTH_BLOCK_CACHE=/d' "$HOST_ENV"
printf 'HEARTH_BLOCK_CACHE=%s\n' "$ARM" | sudo tee -a "$HOST_ENV" >/dev/null

# Prove the arm reached the process that will boot machines: a mode recorded
# only in the CSV and not in the host would be a false A/B.
seen=$(printf '{"op":"cache_mode"}' | sudo "$WRAPPER" rpc | jq -r '.result.block_cache')
[ "$seen" = "$value" ] || {
  echo "latency-cache: the host reports cache mode $seen, expected $value" >&2
  exit 1
}

export HEARTH_E2E_HOST_BIN="$WRAPPER"
bash "$(dirname "$0")/latency-matrix.sh" \
  --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" \
  --iterations "$ITER" --out "$OUT" ${COMMIT:+--commit "$COMMIT"} \
  --ops 'cold_start cache_fsync_4k cache_fsync_1m cache_write checkpoint'

printf '\nblock cache: %s (%s; host env after the run)\n' "$value" "$ARM" >> "$OUT/environment.txt"
echo "latency-cache: $value written to $OUT" >&2
