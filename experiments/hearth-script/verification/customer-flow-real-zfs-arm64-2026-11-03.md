# Customer approval flow using real ZFS, 2026-11-03

The test `customer_exec_approval_resumes_from_real_zfs_snapshot` ran in the
isolated dirty checkout based on `96164af90ef3d8604bc3520803d97caed405afa5`.
It used the real Hearth control-plane router, a disposable local PostgreSQL
database, the built-in script supervisor and ordinary approval/journal paths.
A scripted model requested a search, filter and return-ten script. The thread
parked for approval; the test approved its child call, resumed the snapshot,
and observed the expected ten-row result and completed parent and child calls.
It checked that the snapshot reference and parent result were journaled.

Snapshot append, finish and read RPCs were forwarded by a test-only loopback
relay to the actual `hearth-host` RPC binary in a disposable Ubuntu 26.04 ARM64
QEMU guest. The relay checked that its private snapshot dataset was mounted on
real ZFS. QEMU user networking ran with `restrict=on` and exposed only the
relay port on host loopback. The guest used the verified ZFS packages and base
image described in `real-zfs-arm64-qemu-2026-11-03.md`. After the successful
test, guest counters reported one successful finish and three successful read
RPCs. The disposable guest and PostgreSQL instance were stopped.

The focused test ran with `--features synthetic-provider --test builtin_script
customer_exec_approval_resumes_from_real_zfs_snapshot -- --ignored
--test-threads=1`, with `HEARTH_REAL_ZFS_FIXTURE_ADDR` naming the loopback
relay and `HEARTH_TEST_DATABASE_URL` naming the isolated PostgreSQL socket. It
passed one test. In a negative run, snapshot calls were temporarily routed to
the simulated store; the same test failed because the real guest finish count
did not increase. The original fixture code was restored before the pass.

At the successful run the relevant SHA-256 hashes were:

```text
32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926  hearth-host ARM64 binary
6cf3fffa1a23292e97061afd306eb7c7f31ab30ed9079114a437cfe17fdcaecd  crates/hearth-control/tests/support/real_zfs_guest_relay.py
37297647f8bdc8369c3ec638e2655a9affe403c7ea600626f6ea24ccaa08b017  crates/hearth-control/tests/builtin_script.rs
f6072f39d5d3c72db5a2945b0d4ac9f78cb6381e7e09b0891f4087b3e3747e8c  crates/hearth-control/tests/common/mod.rs
```

This is not a full production deployment: the model, search tool, machine
lifecycle and guest script runner were test fixtures; the snapshot RPC used a
test relay rather than the production host SSH transport. It does not qualify
Firecracker, a real external MCP server, or physical host power loss. The
ignored test deliberately fails if its explicit isolated relay is unavailable;
it must not be interpreted as passed when skipped.
