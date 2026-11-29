# shellcheck shell=bash
# Flush a machine's device cache before a snapshot taken outside hearth-host.
#
# Firecracker's drive keeps its default `Unsafe` cache: the guest is told its
# flushes worked, but the blocks sit in the host's page cache until writeback.
# A `zfs snapshot` sees only what reached ZFS, so a snapshot of a running
# machine can miss writes the guest was told were finished
# (docs/verification/checkpoint-flush-2026-10-30). `Host::checkpoint` flushes
# first; these scripts take their own snapshots, so they must do the same.
#
# The snapshot is still crash-consistent at the filesystem level: it is a
# point-in-time image of a running guest, not a clean shutdown. The flush only
# adds writes that had already completed before the snapshot.

command -v blockdev >/dev/null 2>&1 && FLUSH_BIN=$(command -v blockdev)
for dir in /sbin /usr/sbin; do
  [ -n "${FLUSH_BIN:-}" ] && break
  [ -x "$dir/blockdev" ] && FLUSH_BIN="$dir/blockdev"
done

flush_device_tree() { # flush_device_tree <dataset>...
  local ds dev
  for ds in "$@"; do
    # Volumes under a tree; a filesystem has no device to flush.
    while IFS= read -r dev; do
      [ -n "$dev" ] || continue
      dev="/dev/zvol/$dev"
      # A volume whose node is absent (volmode=default, or not yet opened) has
      # nothing this process can flush; the guest's own writes still reach ZFS
      # through its normal path.
      [ -b "$dev" ] || continue
      [ -n "${FLUSH_BIN:-}" ] || {
        echo "flush-devices: blockdev is missing; refusing to snapshot $dev unflushed" >&2
        return 2
      }
      "$FLUSH_BIN" --flushbufs "$dev" || return
    done < <(zfs list -H -o name -t volume -r "$ds" 2>/dev/null || true)
  done
}
