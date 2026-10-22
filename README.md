# Hearth

Self-hosted dev machines: persistent Firecracker microVMs that keep their disk, name and address across stop, start, resize and clone, with a durable agent built in (later slices). The design is in [docs/DESIGN.md](docs/DESIGN.md).

[Warfare](docs/WARFARE.md) provides per-Mac Secure Enclave SSH identities and public-key sync across devices, with optional GitHub registration. Private keys stay on their originating Macs. Local macOS use needs no Apple Developer account, paid membership, or provisioning profile; see the linked setup and verification instructions.

**Status: slices 1 and 2 done** ([control plane plan](docs/plans/slice-2-control-plane.md)); the web console is next ([console plan](docs/plans/console-c1.md)). Acceptance for slice 2: `scripts/smoke-slice2.sh`. `hearth-host` manages machines on a single host. `hearth-control` keeps the registry (Postgres), decides every action in one `authorize` function, audits everything, and drives hosts over SSH. People sign in through the organisation's own OIDC provider, either with `hearth login` (PKCE, loopback redirect) for the CLI or in a browser at `/auth/web/login`. The browser gets an HttpOnly cookie session, and every change it makes needs a matching Origin and CSRF token. Access is by SSH certificate: the control plane's CA signs a five-minute certificate for one machine for anyone allowed `machine.ssh`, and `hearth ssh <team>/<machine>` or plain `ssh <machine>.<team>.hearth` (after `hearth config ssh --install`) uses it. Nothing is copied onto machines when people join or leave. Connections go through the control plane as a WebSocket tunnel: connecting to a stopped machine starts it, and a machine with no open connection for its `idle_stop_minutes` (default 30) is stopped again. Its disk is kept either way. There is no agent, model gateway or browser access yet.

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
| `rpc` | One JSON request on stdin, one JSON response on stdout. This is the control plane's interface (slice 2), run as an SSH forced command. Unknown operations and fields are refused. |

**Certificate access.** `machine create` and `machine clone` take `--user-ca <ca.pub>` and `--principal <p>` (repeatable). The guest then accepts OpenSSH certificates signed by that CA that carry one of those principals, as root. Without them no certificate is accepted. A clone never keeps its source's principals, so a certificate for one machine does not open its clones.

A VMM that dies on its own shows up as `stopped` with `last_stop: crashed`, and its TAP device is removed.

Identity files are written into a guest-controlled disk. Directories that are symlinks become real directories, files are recreated rather than written through links, and the disk is mounted `nosuid,nodev,noexec`, so a disk cannot redirect writes onto the host.

Not in slice 1:
- memory snapshots;
- the jailer (added later, and now required to start a machine; it has not run on a real host yet, see `docs/releases/readiness.md`);
- outbound network (guests have no default route);
- clones of running machines.

## Develop

On a Linux host: `cargo test`. Every host side effect goes through the `Sys` trait, and `FakeSys` simulates it, so the unit tests need no root, KVM or ZFS.

From a Mac, build and test inside a Lima VM, which is also where the smoke test runs:

```bash
scripts/lima-dev.sh cargo test          # sync the working tree into the VM, then cargo there
scripts/lima-dev.sh cargo clippy --all-targets -- -D warnings
scripts/lima-dev.sh install             # release build, installs hearth-host in the VM
```

A static Linux binary for another host, built on the Mac without a cross toolchain:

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

## License

Hearth's own code is licensed under the [MIT License with an OpenAI/Anthropic rider](LICENSE). It grants the MIT permissions to everyone except OpenAI, Anthropic, their affiliates, and anyone acting for them, who get no rights. This is not an OSI-approved open-source license.

Third-party code keeps its own license, and the rider covers only Hearth's changes to it:
- files derived from [nanocodex](https://github.com/gakonst/nanocodex) in `crates/agent/` (MIT OR Apache-2.0; see `crates/agent/PROVENANCE.md`);
- `crates/hearth-control/src/read_only.rs`, derived from Codex (Apache-2.0);
- the vendored gitleaks rules and d3, under the license files beside them.
