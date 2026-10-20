# Real-stack gate attempt in fcnest (2026-10-20)

The owner approved downloading the Firecracker jailer and a libguestfs
appliance into `fcnest`, and running the real-stack gate (KVM + ZFS boot
smoke, `scripts/smoke-slice1.sh`).

**Result.** Blocked before any install. The jailer is downloaded and
verified. Nothing is installed, nothing booted, and no pool was created.

## What is in fcnest

Read on 2026-10-20.

| | |
|---|---|
| VM | Lima 2.2.0, `vz`, aarch64, 4 vCPUs, 2.5 GiB RAM, 20 GiB disk (1.5 GiB free) |
| OS | Ubuntu 24.04.4 LTS, systemd 255 (255.4-1ubuntu8.18) |
| KVM | `/dev/kvm` exists (`root:kvm` 0660). The login user is not in `kvm`. |
| cgroup v2 | `cpu memory pids` delegated at the root |
| Firecracker | `/usr/local/bin/firecracker` v1.17.0, root-owned |
| ZFS | `zfs` and `zpool` installed, no pools |
| Guest images | `~/fc/vmlinux` and `~/fc/rootfs.squashfs` (Firecracker CI) |
| libguestfs | none: no QEMU system binary, supermin, Python binding or fixed appliance |
| Rust targets | `aarch64-unknown-linux-gnu` only (no musl) |
| Mac host | 16 GiB RAM, 8.8 GiB free on the data volume |

## Fetched (staged, not installed)

Staging directory: `~/hearth-realstack-staging-20261020` in fcnest (35 MB).

| File | From | Bytes | Check |
|---|---|---|---|
| `firecracker-v1.17.0-aarch64.tgz` | `github.com/firecracker-microvm/firecracker/releases/download/v1.17.0/` | 7,294,031 | SHA-256 `e351ebe4…e2256` matches the published `.sha256.txt`. The same tarball, with this jailer, was already in `~/fc` since 2026-10-16, so this download duplicated it. |
| inside it: `jailer-v1.17.0-aarch64` | same | 2,012,584 | SHA-256 `4d8d2dd4…ddec8`, as in the release's `SHA256SUMS`; static aarch64 ELF; `Jailer v1.17.0` |
| inside it: `firecracker-v1.17.0-aarch64` | same | 3,377,624 | byte-identical to the installed `/usr/local/bin/firecracker` (`fe726e0b…756c`), so the jailer matches that build |
| `libguestfs-tools`, `guestfish`, `libguestfs0t64` debs | `ports.ubuntu.com/ubuntu-ports`, noble/universe | 3,934,170 | apt-verified; fetched only to find which package ships `libguestfs-make-fixed-appliance` (it is `libguestfs-tools`) |

**What a libguestfs install would fetch** (`apt-manifest.txt`, from
`apt-get --print-uris`):

- `python3-guestfs` and `libguestfs-tools`, without recommends: 97
  packages, 38,880,514 bytes from `ports.ubuntu.com`.
- Installed size: 211,636 KiB, before the fixed appliance is built.
- Largest packages:
  - `qemu-system-arm` 10.3 MB;
  - `guestfs-tools` 5.6 MB;
  - `libguestfs0t64` 3.3 MB.

The upstream fixed appliances on libguestfs.org are x86_64-only, so on
aarch64 the appliance would be built locally with
`libguestfs-make-fixed-appliance`.

## Why nothing was installed

1. **systemd 255 has no `PrivatePIDs=`.**
   - The filesystem appliance launcher (`hearth-host`,
     `sys/filesystem.rs`) runs every guest-filesystem operation (image
     import, growth, account writes) in a transient unit with
     `PrivatePIDs=yes`.
   - systemd added that setting in v257. In fcnest,
     `systemd-run --property=PrivatePIDs=yes /bin/true` fails with
     `Unknown assignment: PrivatePIDs=yes`. `PrivateIPC=yes` works.
   - Hearth has no host-mount fallback, even in unsafe development mode, and
     must not weaken the sandbox. So no image can be imported and no machine
     created on this VM, whatever is installed.
2. **Disk.**
   - The smoke admits a run only with 16 GiB free on the state and pool
     filesystems (an 8 GiB sparse pool plus an 8 GiB image reserve).
   - fcnest has 1.5 GiB free of 20 GiB. Growing its disk means stopping the
     VM, and its writes land on a Mac volume with 8.8 GiB free.
3. **Memory.** 2.5 GiB must hold a Firecracker guest, the jailer's 256 MiB
   per-VM headroom and the appliance's QEMU. Raising it means restarting the
   VM.
4. **x86_64.** The gate as defined includes an x86_64 smoke. This Mac and
   fcnest are aarch64, so an fcnest run could only ever be partial evidence.

## What would let the gate run

- **An x86_64 Linux host.** It needs KVM, systemd 257 or later (for example
  NixOS from `deploy/nixos`), ZFS, 16 GiB or more free, and several GiB of
  RAM. This is plan item C02. It is the only place the gate as defined can
  pass.
- **An aarch64 pre-check.** A VM with systemd 257 or later (for example
  NixOS or Ubuntu 25.10), 6 GiB or more of RAM and a 40 GiB disk. It needs
  Mac disk freed first, for example by archiving to the LaCie drive. It
  would prove the jailed boot and the appliance on aarch64 only.

The staged jailer is ready for either.

**Next.** The owner chose an x86_64 host. What it needs, how Claude connects
and what runs there: [real-stack host](../../operations/real-stack-host.md).
Its preflight (`scripts/gate-host-preflight.sh`) was checked against fcnest
as a known negative. It reported exactly the blockers above (aarch64, no
vmx/svm, systemd 255 with no `PrivatePIDs`, 1 GiB free, 2.4 GiB RAM) and
passed the rest, including the KVM ioctl. The libguestfs set is not worth
installing on this Ubuntu 24.04 VM: the launcher could not use it.
