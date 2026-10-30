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

- Whether `zfs set volmode` recreated `beta`'s device node: answered by the
  merged-tree run below (it does, keeping its device number).
- Random-seed removal inside a booted guest (the seed file is root-only; the
  fixture test covers the removal).
- The NixOS guest image's daily `fstrim` (evaluation only).
- Physical host, udev/LVM probing of zvols, Firecracker 1.15.1 with discard off.

## Merged tree `0195d39` on hearthtest

slice-2 at `0195d39` (this branch merged with the one-appliance-session cold
start), source copied with `git archive`. Same host, ZFS 2.4.1-1ubuntu5.1,
Linux 7.0.0-28, Firecracker v1.17.0.

**Linux `hearth-host` suite** (same command, target `~/hearth-target`, `-j2`):
217 passed, 0 failed, 0 ignored, including the random-seed, catch-up,
partition, discard and entropy tests.

**What `zfs set volmode=dev` does to an existing zvol**
([`volmode-t0.py`](volmode-t0.py), polling `/dev/zvol/<ds>` every ~0.2 ms after
`zfs set` returns, as `Path::exists` would):

| | Idle, 30 rounds ([log](volmode-t0-idle.log)) | 4 busy loops + fsync writer, 30 rounds ([log](volmode-t0-load.log)) |
|---|---|---|
| Device present when `zfs set` returned | 0 | 30 |
| Device removed, then re-added | 30/30; gone at 0.01–0.04 ms, back at 2.0–7.8 ms | not seen: the sampler, starved for CPU, slept through the gap |
| Device number after | 230:0 each time (the same) | 230:0 each time |

Separately, under the same load, a GPT partition node on a `volmode=default`
volume was gone within 1 s of `volmode=dev`. In 10 rounds where another zvol
was created at the same moment as the `volmode` change, the new volume never
took the changed volume's device number (it got 230:16; the changed one kept
230:0).

So ZFS does recreate the node, and `zfs set` can return before it does.
`catch_up_volume`'s `wait_for_path` checks only that the path exists, so on a
loaded host it can return while the old node is still there; a device access
during the following few-millisecond gap would fail that start. No case was
seen where the node came back with another device number, so a jail node
staged from the old one still named this volume.

**Real-stack catch-up trial** ([`catchup-trial.sh`](catchup-trial.sh),
[log](catchup-trial.log)): one machine whose volume was set back to
`volmode=default compression=off` before each of 12 starts, release
`hearth-host` and static `hearth-fs-worker` from `0195d39`, root-owned inputs.

| | Idle (6) | Under load (6) |
|---|---|---|
| Starts ok | 6 | 6 |
| Properties after start | `dev lz4` every time | `dev lz4` every time |
| Jail rootfs node = live zvol device number | 6/6 (230:16) | 6/6 (230:16) |
| Guest answers SSH | 6/6 | 6/6 |
| Start time | 18.5–21.9 s | 39.6–58.9 s |

A first attempt with the kernel and rootfs under the user's home directory was
refused before any volume was made ("filesystem appliance paths require
root-owned non-writable ancestry") and left no pool, state root or marker.

Still not shown: physical host; a start racing the recreation gap (0 of 12
here); whether waiting for the node to be replaced (for example a new inode), not
just present, is worth adding to `catch_up_volume`.

