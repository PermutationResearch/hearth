# ARM64 Linux seccomp probe, 2026-11-03

This used the dirty isolated checkout based on
`96164af90ef3d8604bc3520803d97caed405afa5`. The release runner was
cross-built for `aarch64-unknown-linux-musl`; SHA-256:
`75264a63e613106df8f76f0ead8805a3ff3eb35002a92c5a5eeb8bbed2d0252f`.
The feature-gated sandbox probe SHA-256 was
`cd45540175706d83ea6059359f10c808e5d5309033b63c4663c120e7fe264490`.

QEMU 11.0.3 used HVF, two CPUs, 768 MiB RAM, and no network device. Its
disposable overlay was backed by a local copy of the Ubuntu 26.04 minimal
ARM64 image with SHA-256
`b0bb7d1dba37af81c0f74cb5e3bba3a9837e89856e38edf9cecc4a88d6afe5d5`.
The guest kernel was `7.0.0-38-generic`. The local copy and overlay were
removed after shutdown; the source image was not modified.

The first guest verified `NoNewPrivs: 1`, `Seccomp: 2`, an address-space
limit of 33,554,432 bytes, deterministic snapshots, resume, and fuel
exhaustion. A separate process called `socket`, `openat`, and `execve` after
entering the filter and observed `EPERM`; a previously inherited pipe
descriptor returned `EBADF`. An unconfined version of the probe failed.

A second guest ran `tests/linux_sandbox_regression_probe.py` with three
separately built test mutants, each adding one of those syscalls to the
allowlist, and a runner mutant that omitted filter installation. Its serial
output was:

```text
HEARTH_MUTANT_CAUGHT msock
HEARTH_MUTANT_CAUGHT mopen
HEARTH_MUTANT_CAUGHT mexec
HEARTH_MUTANT_CAUGHT missing_filter
HEARTH_SANDBOX_REGRESSION_PASS
```

The mutants' SHA-256 values, in that order, were
`dc6e31e8199b0dfaf4a5d110be48dfafe3c362f350ab4f9a55a5ae6944f497bd`,
`1b73e684bb3d0bac690713bdb2487d6eecc8bf32aeca1d3b4e682899bc017ad1`,
`5a20d41ee7738ce206a670b099a3c16d97e7120e97bcf55dfb282beeaecb79d9`, and
`4f2af1f039b43209aa153708a40874227aba0330811905de036d4c1c8145ba40`.
Each negative test ran inside the network-disabled disposable guest.

This is an ARM64 process-level test, not a full-system security proof. It
does not qualify x86_64 execution, the NixOS guest image, Firecracker,
production SSH descriptor handling, ZFS, or startup latency.
