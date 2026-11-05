# Large runner exchange in an ARM64 Linux guest, 2026-11-03

An offline disposable Ubuntu 26.04 ARM64 QEMU guest ran the current static
Hearth runner, built from the dirty isolated checkout based on
`96164af90ef3d8604bc3520803d97caed405afa5`. The probe parked a script, resumed
it with a 6 MiB tool result, then resumed the next call with a 5 MiB result.
The final request was 13,632,118 bytes and completed under the runner's
134,217,728-byte address-space limit. The guest reported:

```text
HEARTH_LARGE_RUNNER_PASS request_bytes=13632118 rlimit_as=134217728
```

The VM used a disposable qcow2 overlay and no network device; it shut down
after the probe. This establishes one combined-size case, not every possible
maximum-size combination. It does not test Firecracker, NixOS, the SSH
transport, a live MCP service, or physical-host durability. Separate local
SSH tests covered a 13 MiB request, an 18 MiB response, incomplete writes,
and above-limit rejection.

```text
9bca0cfe1e6fb99683438aa3bd9e8155e2896188a9fcf8f0a89b4611cd3e96a1  ARM64 runner
3ad49f41084753844c4f71f31527b71b51b7b54a1ce09562b5531b1283c61e0e  experiments/hearth-script/tests/linux_large_runner_probe.py
e358c8aaf58dce9eedd79b2329613039181274b75e382e39fb675ef32f62305f  experiments/hearth-script/src/protocol.rs
b2b4d67c6e26019f92c10f19df090c9b60479706a0d3fc842084e28b89ed53e0  crates/hearth-control/src/sshexec.rs
```
