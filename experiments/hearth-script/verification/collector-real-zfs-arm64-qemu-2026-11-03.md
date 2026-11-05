# Audited snapshot collection against real ZFS, 2026-11-03

The explicitly enabled `collector_recovers_lost_reply_on_real_zfs` integration
test passed one test with the restricted `hearth_app` database role. It used
the actual `Control::collect_script_snapshots` authorization and audit path,
a disposable local PostgreSQL database, and a test-only loopback relay to the
actual ARM64 `hearth-host` RPC in a disposable QEMU guest. The guest created
a unique file-backed ZFS pool and checked that the snapshot dataset was mounted
from that pool. Its QEMU user network was restricted and forwarded the relay
port only to host loopback.

The test published a journaled snapshot and an orphan, then injected loss of
the first successful removal response. It observed the failed audit and
durable Postgres claim, retried through the same operator operation, and
observed successful claim recovery while the journaled bytes remained intact.
It republished the orphan bytes and verified that a delayed retry of the old
generation did not delete them. Guest counters recorded two inventory calls,
three successful removal RPCs, three finishes and two reads. The test then
requested relay shutdown and the guest reported `HEARTH_REAL_ZFS_RELAY_EXPORTED`.

The guest relay and the host binary were copied into the guest seed; their
hashes below were independently checked against that seed. The checkout was
dirty and based on `96164af90ef3d8604bc3520803d97caed405afa5`:

```text
03321e2207be82cdc94525caec9a7fc1ad694fe27089a5e5f1ffb1e20a59de1d  script_snapshot_transport.rs
45a38728e995286e1aeaecfe58f5a0447efc463159776bb7b10ccba8d73ddc0b  real_zfs_guest_relay.py
1353415813073bdf5e5d023c1a974853c2f4efa51897f10e6d6b051d217629ea  hostrpc/script_collection.rs
9a25eb0e1e4bb66be3d7be129f5f49bcc4ae4f138db61a3356aa38f1f675d92a  service/script_collection.rs
24b9ae0ad7217461873e4c4ea762707ea40d3540ca90b1a1b2ec54e65a7c31d9  ARM64 hearth-host binary
6da62c88c0ec7c3735d3098a302bd4cde37343d139a32f8c6f83ca3a71da30df  macOS integration test binary
```

The snapshot transport used a test relay rather than production SSH, and the
test injected response loss rather than terminating a control-plane process.
It is not physical power-loss or production-host qualification. The guest
console is `/private/tmp/hearth-zfs-collector-qualification/console.log`.
