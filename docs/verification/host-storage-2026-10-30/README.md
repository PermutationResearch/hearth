# Host storage hardening on a Linux host — 2026-10-30

Branch `feat/host-storage-hardening` at `0ad2c98` (source copied with `git archive`
into a fresh directory). Host: `hearthtest` (Lima, Ubuntu, Linux 7.0.0-28 aarch64,
nested KVM, 3 GiB), ZFS 2.4.1, Firecracker v1.17.0 from `/usr/local/bin`. A nested
host, not the physical-host qualification `docs/ARCHITECTURE.md` keeps open.

## Linux `hearth-host` suite

```bash
CARGO_TARGET_DIR=~/hhst-target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 \
  CARGO_PROFILE_TEST_DEBUG=0 cargo test --offline --locked -j1 -p hearth-host --all-targets --no-fail-fast
```

214 passed, 0 failed, 0 ignored. The two long-socket-path vsock tests that fail
on macOS (sun_path length) pass here.

## Real-stack trial

[`discard-trial.sh`](discard-trial.sh), run as root with this branch's release
`hearth-host` and static `hearth-fs-worker` installed in a root-owned scratch
directory, `/etc/hearth/host.env` for the rest, the staged Firecracker CI kernel,
and a copy of the staged Ubuntu 24.04 CI rootfs whose `/etc/fstab` mounts `/`
with `discard` (the original's fstab is unconfigured and its `fstrim.timer` is
not enabled). It owns a fresh 6 GiB file-backed pool and state root and removed
both. Output: [`discard-trial.log`](discard-trial.log).

| What | Result |
|---|---|
| Image `zfs create` with the new options | accepted; `volmode=dev compression=lz4 volblocksize=16K` |
| Machine `zfs clone -o volmode=dev -o compression=lz4` | accepted; same properties |
| Old volume catch-up | `beta` set to `volmode=default compression=off`, started: properties back to `dev`/`lz4`, the jailed boot succeeded and the guest answered SSH |
| Config with discard on | drive `{"discard":true,"io_engine":"Sync",…}`, `"entropy":{}`; Firecracker 1.17.0 booted it |
| Guest discard, on (`alpha`) | `discard_max_bytes=134217728`; zvol referenced 180 → 524 MiB after writing 400 MiB, 180 MiB after deleting it |
| Guest discard, off (`beta`) | `discard_max_bytes=0`; 180 → 413 MiB after writing, 568 MiB after deleting |
| Entropy device | both guests list `virtio_rng.0` |

## Not shown

- Whether `zfs set volmode` recreated `beta`'s device node: the catch-up waited
  for the node and the boot succeeded; the image has no partition table, so
  hidden partitions were not observable either way.
- Random-seed removal inside a booted guest (the seed file is root-only; the
  fixture test covers the removal).
- The NixOS guest image's daily `fstrim` (evaluation only).
- Physical host, udev/LVM probing of zvols, Firecracker 1.15.1 with discard off.
