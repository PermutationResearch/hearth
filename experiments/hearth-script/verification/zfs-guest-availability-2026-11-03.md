# Disposable guest ZFS availability, 2026-11-03

The isolated dirty checkout based on
`96164af90ef3d8604bc3520803d97caed405afa5` cross-built `hearth-host` for
`aarch64-unknown-linux-musl`. The ELF SHA-256 was
`32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926`.

A disposable Ubuntu 26.04 ARM64 guest ran under QEMU 11.0.3 with HVF, 768 MiB,
two CPUs and no network device. It used a temporary overlay backed by a
local copy of the image with SHA-256
`b0bb7d1dba37af81c0f74cb5e3bba3a9837e89856e38edf9cecc4a88d6afe5d5`.
The guest kernel was `7.0.0-38-generic`. The guest ran
`crates/hearth-host/tests/real_zfs_snapshot_probe.py`, which reported:

```text
HEARTH_REAL_ZFS_UNAVAILABLE missing=zpool
```

The guest then powered off. No ZFS pool was created and no real snapshot RPC
was exercised. The probe requires an explicitly marked disposable root guest
and, when the ZFS tools and module are present, creates a fresh file-backed
pool inside that guest. It tests chunk retries, export/import, and corruption
detection; it does not establish power-loss durability. A separate host-side
guard check confirmed it refuses to run without the disposable-guest marker.
