# Fenced snapshot removal on real ZFS, 2026-11-03

A disposable Ubuntu ARM64 QEMU 11.0.3 guest with HVF, two CPUs, 1 GiB RAM,
and no network device ran the current `hearth-host` RPC against a new,
uniquely named file-backed ZFS pool. Its writable disk was a fresh temporary
qcow2 overlay. The pool was exported before guest shutdown.

The probe exited zero and printed:

```text
HEARTH_REAL_ZFS_PASS chunk_retry=ok export_import=ok digest_corruption=detected fenced_retry=ok pending_recovery=ok
HEARTH_GUEST_PROBE_EXIT=0
```

The probe checked that removal is disabled by default; removed a snapshot
with generation 1; republished the same bytes; exported and imported the pool;
and verified that retrying generation 1 preserved the new publication. It then
forced generation 2 to fail on an invalid partial file, removed the invalid
file, exported and imported the pool, and verified that retrying generation 2
completed and generation 1 was refused. Each RPC was a separate host process.
This tests process restart and pool export/import after a controlled failure;
it is not a host power-loss test or a Postgres/control-plane collection test.
Cloud-init logged a `BrokenPipeError` during the subsequent guest shutdown,
after the pass and zero-exit markers. The guest powered down.

The tested dirty checkout was based on
`96164af90ef3d8604bc3520803d97caed405afa5`. SHA-256 identities:

```text
24b9ae0ad7217461873e4c4ea762707ea40d3540ca90b1a1b2ec54e65a7c31d9  ARM64 hearth-host binary
e5cf4956940222ce406fc570dfeefa8ab5acccfc8b93514c7c0d24cb0c9b9b3b  real_zfs_snapshot_probe.py
ca4832918113e8c78a25ee3f3080787f60bb30c848589334a41110ec8a7e5c59  host/script_snapshots.rs
52ca9be79f427d3d88fccaed0b3bd7970e98fd6d1da5514276979f044a16867c  host/rpc.rs
e851d002ee7ac9c62144bfdcdce63cce2b855e8822c1202f409d6d0196c1b44f  host/main.rs
```

The binary and probe hashes were independently checked against the guest seed.
The overlay used the same base-image path described in
`real-zfs-arm64-qemu-2026-11-03.md`; its earlier recorded hash was not
recomputed for this run. The local console log is at
`/private/tmp/hearth-zfs-fenced-qualification/console.log`.
