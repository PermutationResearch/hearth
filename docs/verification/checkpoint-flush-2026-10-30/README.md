# Checkpoint flush, 2026-10-30

A checkpoint of a running machine (`Consistency::Crash`) is a ZFS snapshot of
its volume taken while the guest writes. Until this change it was taken with
no flush, and it missed writes the guest had already synced.

## Cause

Firecracker's drive keeps its default `cache_type`, `Unsafe`: the device
does not offer the guest a flush command, so the guest treats it as write
through and its `sync` ends once Firecracker has written the blocks
(Firecracker `docs/api_requests/block-caching.md`). Firecracker writes the
volume's device without `O_DIRECT`, so those blocks sit in the host's page
cache for the device until writeback (`dirty_expire_centisecs` = 30 s). A
snapshot sees only what reached ZFS.

## Change

`Host::checkpoint` runs `blockdev --flushbufs /dev/zvol/<pool>/machines/<name>`
before the snapshot whenever the consistency is `crash`
(`Host::flush_device`). A stopped machine with no disk writer has nothing
cached: closing the device's last opener flushes it.

## Evidence

All on hearthtest (Ubuntu 26.04, ZFS 2.4.1, Firecracker 1.17, jailer), with
a fresh file-backed pool, the Firecracker CI kernel and Ubuntu 24.04 rootfs.

### How Firecracker opens the disk, and when a synced write reaches ZFS

[`cp-timeline.sh`](cp-timeline.sh), [log](cp-timeline.log). The guest sees
`vda` as `write through`. Firecracker holds the device as `/rootfs` with
flags `02400002` (`O_RDWR | O_LARGEFILE | O_CLOEXEC` on arm64; no
`O_DIRECT`, `0200000`). Each round writes and syncs a file in the guest and
takes snapshots at fixed offsets after `sync` returned:

| Round | Flush first | +0 s | +0.25 s | +0.5 s | +1 s | +2 s | +4 s | +8 s |
|---|---|---|---|---|---|---|---|---|
| 1 | no | - | - | - | - | - | - | file |
| 1 | yes | file | file | file | file | file | file | file |
| 2 | no | - | - | - | - | - | - | - |
| 2 | yes | file | file | file | file | file | file | file |

### A real checkpoint

[`checkpoint-real.sh`](checkpoint-real.sh), [log](checkpoint-real.log): this
branch's `hearth-host` (debug build). Each of three rounds writes and syncs
`~/fresh-<round>` in the running machine, then takes a bare `zfs snapshot`
(a checkpoint as it was before this change) and a checkpoint through
`hearth-host rpc` op `checkpoint`, and reads the file from a read-only mount
of a clone of each (mounting replays ext4's journal).

| Round | Bare snapshot | Checkpoint | Consistency | Machine |
|---|---|---|---|---|
| 1 | missing | `round-1` | crash | running |
| 2 | missing | `round-2` | crash | running |
| 3 | missing | `round-3` | crash | running |

A control run (`DIAG=1`) wrote and synced a file, waited 40 s and took a bare
snapshot: the file was there through the same mount, so "missing" above is
the snapshot's content, not the probe.

The first run of this script read a stale `hearth-host`: `cargo test` had
not relinked the binary, and both snapshots missed the file. It was rebuilt
with `cargo build -p hearth-host --bin hearth-host` (sha256 `df357a28…`)
before the runs above.

### Tests

- New `a_running_machine_checkpoint_flushes_the_device_before_the_snapshot`
  (`crates/hearth-host/tests/checkpoint.rs`) failed before the change ("the
  device's cached writes are flushed before the snapshot") and passes after.
- `cargo test -p hearth-host`: 219 passed, 0 failed, in 24 test binaries.
- `cargo clippy -p hearth-host --all-targets -- -D warnings`: clean.
- Red proof `tests/mutations/checkpoint-flushes-device-before-snapshot`:
  baseline passes, defect caught (exit 101).

## Not covered here

- Scheduled snapshots, replication and the backup snapshot of running
  machines took no flush at the time of this record. **Updated 2026-11-01:**
  `scripts/lib/flush-devices.sh` is now sourced by `hearth-snapshots.sh`,
  `hearth-replicate.sh` and `hearth-backup.sh`, which flush every machine
  volume before their recursive snapshot. The snapshots are still
  crash-consistent at the filesystem level; they now also hold writes the
  guest was told were finished.
- With `Unsafe`, a host crash loses writes a guest synced. `Writeback` would
  make each guest flush an `fsync` on the device; that changes every
  machine's write performance and is not done here.
- The trial clone on `feat/machine-aware-tools` has its own copy of this
  flush; the two should share `Host::flush_device` when that branch merges.
