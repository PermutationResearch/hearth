# Hearth sandbox inside nested Firecracker, 2026-11-03

A disposable ARM64 Ubuntu 26.04 guest ran under QEMU 11.0.3's TCG software
emulation on macOS, with `virt,virtualization=on,gic-version=3`, a Cortex-A72
CPU, two vCPUs and 1 GiB RAM. It used a fresh qcow2 overlay over the read-only
base image identified in `real-zfs-arm64-qemu-2026-11-03.md`. Its QEMU user
network had `restrict=on` and no forwarded ports. The guest reported KVM API
version 12 and launched Firecracker v1.17.0 as a nested microVM. Firecracker
used one vCPU, 128 MiB RAM, no network interfaces, and a minimal initramfs.

The microVM init ran Hearth's one-shot sandbox runner with an address-space
limit of 128 MiB and requested `return 42;`. It also ran the existing sandbox
syscall probe. The guest console contained:

```text
HEARTH_KVM_PROBE_API=12
HEARTH_FIRECRACKER_EXIT=0
HEARTH_FC_RUNNER_EXIT=0
{"status":"done","result":42,"event":{"type":"done","cell_id":7,"content":[{"text":"42","type":"text"}],"stored":{}}}
HEARTH_FC_RUNNER_PASS
HEARTH_SANDBOX_PROBE_PASS socket=denied open=denied exec=denied inherited_fd=closed
HEARTH_FC_SANDBOX_PASS
HEARTH_FIRECRACKER_SANDBOX_PASS
```

The microVM powered off and Firecracker exited 0; the outer disposable guest
then shut down. `tests/firecracker_guest_init.sh` is the exact init script
extracted from the tested initramfs, and `tests/firecracker_nested_probe.py`
is the exact outer-guest probe. Tested SHA-256 values:

```text
f58f1f4ce6a01d89e567638bb636ab779e38589e1b1267f73ccde948fba129a3  outer guest probe
ea22122170ae1f44a60d1d5cfb4fa5226b17a7c09e15c8c0aa00fce2609d7840  microVM initramfs.gz
fe726e0b43c04363ac07e358be4dee982c3947c65ed3ae10c770fef5e1cd756c  Firecracker v1.17.0 ARM64 binary
ba2081f71b3405e7f7be606b849b5341d2272dcb79999cb67f8061e711d0883f  Firecracker CI vmlinux-6.18.56 ARM64
75264a63e613106df8f76f0ead8805a3ff3eb35002a92c5a5eeb8bbed2d0252f  Hearth sandbox runner
cd45540175706d83ea6059359f10c808e5d5309033b63c4663c120e7fe264490  Hearth sandbox syscall probe
c2f279d1d5640a0f327890d41cad594c0f059f3fed3f96dd72fdcc4f5e18ec02  Ubuntu ARM64 static BusyBox
```

The official Firecracker release archive was verified against its GitHub
release SHA-256; the Ubuntu BusyBox package was verified against Ubuntu's
package SHA-256. The kernel came from the Firecracker CI artifact bucket and
its hash above identifies the downloaded file. The runner and syscall probe
were built from the dirty isolated candidate based on
`96164af90ef3d8604bc3520803d97caed405afa5`.

This tests the actual Firecracker VMM and selected sandbox denials in an
emulated nested-KVM environment. The initramfs ran as root, is not Hearth's
NixOS guest image, and does not exercise the customer approval, SSH, gateway,
or ZFS paths inside Firecracker. It does not measure production performance or
qualify a production host, jailer, guest image, or physical power-loss behavior.
