# Hearth

Self-hosted dev machines: persistent Firecracker microVMs that keep their disk, name and address across stop, start, resize and clone, with a durable agent built in (later slices). The design is in [docs/DESIGN.md](docs/DESIGN.md).

**Status: slice 1 in progress.** `hearth-host` manages machines on a single host. There is no control plane, agent, model gateway or browser access yet.

## What works in slice 1

`hearth-host` (Rust, deps: `serde`, `serde_json`) runs as root on a Linux host with KVM, ZFS and `firecracker`.

| Command | What it does |
|---|---|
| `image import` | Turns a squashfs rootfs into a sparse ext4 zvol with an `@base` snapshot. Baked-in SSH host keys are stripped. |
| `machine create` | Makes a ZFS clone of the image, gives it a fixed /30 address (encoded in the guest MAC), new SSH host keys, a new machine-id and the operator key for root |
| `machine start` / `stop` | Starts: TAP device, Firecracker, waits until SSH answers. Stops: guest `poweroff` over SSH, then SIGKILL after a timeout (recorded as `forced`) |
| `machine resize` | Stopped machines only. vCPU and memory apply on the next boot. Disks grow only (`volsize` + `e2fsck` + `resize2fs`). |
| `machine clone` | Copy-on-write clone of a stopped machine, with its own name, address and identity |
| `machine delete` | Stopped machines only. Clones of the machine are promoted first so they keep their data. |
| `machine list` / `show` / `ssh` | Inspect, and SSH with a pinned host key |

A VMM that dies on its own shows up as `stopped` with `last_stop: crashed`, and its TAP device is removed.

Not in slice 1 yet:
- NixOS images;
- memory snapshots;
- the jailer;
- outbound network (guests have no default route);
- clones of running machines.

## Develop

```bash
cargo test
```

Unit tests run anywhere. Every host side effect goes through the `Sys` trait, and `FakeSys` simulates it.

Static Linux binary from a Mac (no cross toolchain):

```bash
scripts/build-linux.sh aarch64
```

Real lifecycle test, as root on a Linux KVM host (or a Lima VM with `--nested-virt` on Apple Silicon M3+). It uses its own state root and a file-backed pool:

```bash
sudo scripts/smoke-slice1.sh --hearth-host ./hearth-host --kernel vmlinux --rootfs-squashfs ubuntu-24.04.squashfs
```

The kernel and Ubuntu rootfs used so far are Firecracker's CI artifacts (`s3://spec.ccfc.min/firecracker-ci/<build>/<arch>/`). Images are per-architecture: an aarch64 image does not boot on an x86_64 host.
