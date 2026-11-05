# ARM64 Linux runner probe, 2026-11-03

The working tree based on `96164af90ef3d8604bc3520803d97caed405afa5` was
dirty and included the script implementation. The packaged runner was built
offline with `scripts/build-script-runner.sh aarch64` using the Rust
`aarch64-unknown-linux-musl` target. Its ELF SHA-256 was
`fadc3f1950f488e4794b3aaad15414413a54e0921f3dd06a21114ed1e35a4b67`.

QEMU 11.0.3 used Apple HVF, two CPUs, 768 MiB RAM, and no network device. A
temporary qcow2 overlay used the local Ubuntu 26.04 minimal ARM64 cloud image
as its backing file; the image SHA-256 was
`b0bb7d1dba37af81c0f74cb5e3bba3a9837e89856e38edf9cecc4a88d6afe5d5`.
The guest ran Linux `7.0.0-38-generic`. Cloud-init installed the runner at
`/usr/local/bin/hearth-script` and ran the retained
`tests/linux_guest_probe.py` as root.

The probe started the same script twice and compared the snapshot and digest,
resumed it in another runner process, checked fuel exhaustion, and observed
both soft and hard `RLIMIT_AS` as 33,554,432 bytes in `/proc/<pid>/limits`.
The serial console reported:

```text
HEARTH_LINUX_PROBE_PASS snapshot=deterministic resume=ok fuel=exhausted rlimit_as=33554432
```

The guest powered off after the probe. Cloud-init emitted `BrokenPipeError`
during its own shutdown because poweroff was requested from its final stage.
The source image was not modified. This is one process-level Linux probe: it
does not test Firecracker, the NixOS image, the production SSH path, ZFS,
untrusted-script network or filesystem isolation, or startup latency. The
console and disposable disk are temporary host artifacts, not durable state.
