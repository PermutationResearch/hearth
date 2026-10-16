# Hearth

Self-hosted dev machines: persistent Firecracker microVMs that keep their disk, name and address across stop, start, resize and clone, with a durable agent built in (later slices). The design is in [docs/DESIGN.md](docs/DESIGN.md).

**Status: slice 1 done.** `hearth-host` manages machines on a single host. There is no control plane, agent, model gateway or browser access yet.

## What works in slice 1

`hearth-host` (Rust, deps: `serde`, `serde_json`) runs as root on a Linux host with KVM, ZFS and `firecracker`.

| Command | What it does |
|---|---|
| `image import` | Turns a rootfs into a sparse ext4 zvol with an `@base` snapshot. Takes either a squashfs tree (`--rootfs-squashfs`, e.g. Ubuntu) or a bare ext4 image (`--rootfs-ext4`, e.g. the NixOS flake). Baked-in SSH host keys are never used. |
| `machine create` | Makes a ZFS clone of the image, gives it a fixed /30 address (encoded in the guest MAC), new SSH host keys, a new machine-id and the operator key for root |
| `machine start` / `stop` | Starts: TAP device, Firecracker, waits until SSH answers. Stops: guest `poweroff` over SSH, then SIGKILL after a timeout (recorded as `forced`) |
| `machine resize` | Stopped machines only. vCPU and memory apply on the next boot. Disks grow only (`volsize` + `e2fsck` + `resize2fs`). |
| `machine clone` | Copy-on-write clone of a stopped machine, with its own name, address and identity |
| `machine delete` | Stopped machines only. Clones of the machine are promoted first so they keep their data. |
| `machine list` / `show` / `ssh` | Inspect, and SSH with a pinned host key |

A VMM that dies on its own shows up as `stopped` with `last_stop: crashed`, and its TAP device is removed.

Identity files are written into a guest-controlled disk. Directories that are symlinks become real directories, files are recreated rather than written through links, and the disk is mounted `nosuid,nodev,noexec`, so a disk cannot redirect writes onto the host.

Not in slice 1:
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
sudo scripts/smoke-slice1.sh --hearth-host ./hearth-host --kernel vmlinux --rootfs-squashfs ubuntu-24.04.squashfs \
  --nixos-kernel result-1 --nixos-rootfs-ext4 result
```

## NixOS guests

`images/nixos` is a flake. `#rootfs` is a bare ext4 filesystem holding a NixOS 26.05 system (no initrd, no partition table), and `#kernel` is Firecracker's CI kernel, pinned by hash. Outputs are declared for `aarch64-linux` and `x86_64-linux`; only aarch64 has been built and booted. The guest module (`guest.nix`) sets eth0 from the MAC, runs sshd, and leaves hostname, machine-id and SSH host keys to `hearth-host`.

```bash
nix build ./images/nixos#rootfs ./images/nixos#kernel
hearth-host image import nixos --os nixos --kernel result-1 --rootfs-ext4 result --size-gib 4
```

The in-guest firewall is off. Its unit failed to start under the CI kernel, most likely for lack of netfilter support (not investigated further), and filtering belongs on the host's TAP device anyway. To change the guest, import `nixosModules.guest` into your own configuration.

The kernel and Ubuntu rootfs used so far are Firecracker's CI artifacts (`s3://spec.ccfc.min/firecracker-ci/<build>/<arch>/`). Images are per-architecture: an aarch64 image does not boot on an x86_64 host.
