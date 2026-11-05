# One-shot runner measurement, 2026-11-03

The retained JSON file contains all samples and computed statistics from
`tests/linux_runner_benchmark.py`. The runner was the dirty isolated checkout
based on `96164af90ef3d8604bc3520803d97caed405afa5`, cross-built as a static
`aarch64-unknown-linux-musl` release binary with SHA-256
`75264a63e613106df8f76f0ead8805a3ff3eb35002a92c5a5eeb8bbed2d0252f`.

QEMU 11.0.3 used HVF, two virtual CPUs, 768 MiB RAM and no network. The
Ubuntu 26.04 ARM64 guest ran Linux `7.0.0-38-generic`; its image SHA-256 was
`b0bb7d1dba37af81c0f74cb5e3bba3a9837e89856e38edf9cecc4a88d6afe5d5`.
Each case had 10 warmups and 100 recorded samples. Times are microseconds:

| Script outcome | Minimum | Median | p95 | Maximum |
| --- | ---: | ---: | ---: | ---: |
| Return a literal | 181 | 200.5 | 243 | 1883 |
| Park on a tool call | 186 | 206 | 246 | 293 |

Each sample starts immediately before Python launches a new runner process
and ends after its response has been collected and the process has exited.
It includes process creation, the address-space and seccomp setup, parsing,
interpreter work, JSON protocol handling and teardown. The park case also
includes snapshot serialization; it does not dispatch a tool. File-system
caches were warmed. This does not measure interpreter allocation alone,
Firecracker boot, the production guest, SSH, gateway calls, or approvals. It
cannot establish a 60–140 µs sandbox startup claim for Hearth.
