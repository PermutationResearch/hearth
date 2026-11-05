# Customer approval with real runner and ZFS, 2026-11-03

The focused `customer_exec_approval_resumes_from_real_zfs_snapshot` test passed
in the isolated dirty checkout based on
`96164af90ef3d8604bc3520803d97caed405afa5`. The actual control-plane router,
PostgreSQL-backed journal, built-in script supervisor and approval path ran
on the host. A scripted model requested a search, filter and return-ten script.
The test observed the pending approval, approved it, and checked the completed
parent and child and the expected ten-row response.

Both the one-shot Hearth sandbox runner and the `hearth-host` snapshot RPC ran
in the same disposable Ubuntu 26.04 ARM64 guest under QEMU 11.0.3/HVF. The
runner ran as `nobody`, with no supplementary groups, and was invoked for both
start and resume with a 128 MiB address-space limit. The guest relay checked
that the snapshot dataset was mounted on real ZFS. QEMU user networking had
`restrict=on` and exposed only the test relay on host loopback. The guest used
the base image and verified packages in `real-zfs-arm64-qemu-2026-11-03.md`.

The focused test passed one test with `--features synthetic-provider --test
builtin_script customer_exec_approval_resumes_from_real_zfs_snapshot --
--ignored --test-threads=1`, using the isolated PostgreSQL socket and an
explicit `HEARTH_REAL_ZFS_FIXTURE_ADDR` loopback address. The guest recorded two
successful runner calls in the passing run. Across the negative and passing
runs it recorded two successful snapshot finishes, six reads and two runner
calls. In the negative run the test deliberately used the runner surrogate; it
failed because the real guest runner count did not increase. The real-runner
configuration was restored before the passing run. The guest and test
database were stopped after verification.

The tested files had these SHA-256 hashes:

```text
75264a63e613106df8f76f0ead8805a3ff3eb35002a92c5a5eeb8bbed2d0252f  ARM64 sandbox runner
32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926  ARM64 hearth-host
51936ce40daa2d4a184bc2a6c419a6282130d8bedc038f5b73254b3338303a92  crates/hearth-control/tests/builtin_script.rs
f6072f39d5d3c72db5a2945b0d4ac9f78cb6381e7e09b0891f4087b3e3747e8c  crates/hearth-control/tests/common/mod.rs
bd2b9a10b2f207561e113fdcdf6d05cd09080c6544b15836500def31765ea15a  crates/hearth-control/tests/support/real_guest_runner_client.py
a7faa85d1a92602210a2d160984dadb27e7f2c32777c07a48f82d1c8506741c7  crates/hearth-control/tests/support/real_zfs_guest_relay.py
```

The model, search tool and machine lifecycle were fixtures. An SSH fixture and
loopback relay transported requests to the guest, rather than the production
SSH-to-Firecracker and SSH-to-host transports. This does not qualify a real
external MCP service, Firecracker, production guest image, or physical host
power loss. The test is ignored unless its isolated guest and PostgreSQL are
explicitly supplied; a skipped test is not a pass.
