# The Mac bridge host (temporary)

Since 2026-10-22 the owner's personal Hearth instance runs, host and control
plane together, in a Lima VM on the owner's Mac. It is a **bridge**: it exists
so the platform can be used and tested until a real Linux host exists, and it
is retired when that host is enrolled. It is not the production shape.

## Why it is only a bridge

- **Nested virtualization.** Machines are Firecracker microVMs inside a Lima
  VM inside macOS. Tonight's bring-up hit two faults that only exist there
  (see below), and others may follow.
- **An external drive.** The VM's disk is a disk image on the LaCie. Unplug
  it, or let a cable or filesystem hiccup happen, and the VM stops.
- **The laptop.** Everything stops when the Mac sleeps, shuts down or runs
  out of memory or disk. The Mac was at 2.5 GB free and 8 GB of swap during
  the bring-up.
- **A copied setup.** It was assembled from artifacts built elsewhere, not
  from a short, verified procedure.

## Retire it when

All of these hold:

1. A real Linux host is reachable on the tailnet: bare metal or a VM with
   working KVM, systemd 257 or later, ZFS, 8 GB of RAM and 40 GB free, and
   no external-drive or laptop dependency.
2. It was set up from a written procedure (`real-stack-host.md` plus the
   three host fixes below), not by copying this VM.
3. `scripts/smoke-slice1.sh` passes on it in jailed mode, and a thread on one
   of its machines runs tool calls end to end.
4. The owner has moved what they want to keep (threads, notes, machine
   disks) or said they don't need it.

Then stop the VM, remove the launch agents and `tailscale serve` entries, and
archive or delete the disk image.

**Time box (proposed, the owner's to change):** if no real host exists by
2026-11-22, raise it with the owner again rather than letting the bridge
harden into the default.

## What runs where

| Piece | Where |
|---|---|
| VM `hearth` (Ubuntu 26.04, systemd 259, 4 vCPU, 3 GiB) | `/Volumes/HearthVM`, an APFS sparse bundle at `/Volumes/LaCie/HearthVM.sparsebundle`; `LIMA_HOME=/Volumes/HearthVM/lima` |
| Host: Firecracker 1.17 + jailer, ZFS pool `hearth` (file-backed), appliance | in the VM, set up by `/Volumes/HearthVM/staging/host-setup.sh` |
| Control plane, PostgreSQL 18, Dex | in the VM, set up by `/Volumes/HearthVM/staging/control-setup.sh` |
| Model | the owner's ChatGPT plan through `~/.hearth-live/chatgpt-bridge.py` on the Mac (official Sign in with ChatGPT route) |
| Reachability | SSH tunnel launch agent → `tailscale serve`: console `https://<mac>.<tailnet>.ts.net:8445`, Dex `:8446`, tailnet only |
| Start at login | launch agent `local.hearth-live.vm` (attaches the disk image, starts the VM) |

## Faults found during bring-up

### Hearth bugs: any host with systemd 257+

1. **`DeviceAllow=` named the staged device node.** The appliance unit passed
   `DeviceAllow=<workspace>/disk rw`. systemd 257+ refuses any path outside
   `/dev` ("requires device node or pattern"), so the unit never started and
   every image import, disk growth and account write failed. **Fixed** in
   `crates/hearth-host/src/sys/filesystem.rs`: `DeviceAllow=` now names the
   request's `/dev` path and `/dev/kvm`. The policy is unchanged, because
   `stage_device` checks the staged node has the same major:minor. Test
   `device_allow_names_devices_by_their_dev_paths` failed before the fix
   and passes after; all 141 `hearth-host` tests pass. Commit 013e725.
2. **The helper's numeric UID needs an account.** systemd 259 refuses
   `User=1999999` with no user record ("Failed to determine credentials …
   Unknown user"). The bridge adds a login-less system account `hearth-fs`
   (1999999:1999999). `scripts/gate-host-preflight.sh` and
   `real-stack-host.md` still require the range to be account-free. **Owner
   decision:** keep a dedicated account for the helper (and update the
   preflight), or change how the unit names its user. **Decided 2026-11-23:
   a dedicated account.** systemd 257 on Debian 13 refuses the same way
   (`217/USER`). The preflight now requires exactly that account at the
   helper's ID, and `hearth-host` refuses filesystem work without it, before
   taking a disk. `deploy/nixos/host.nix` creates `hearth-fs`, and
   `real-stack-host.md` installs it.
3. **`hearth.slice` does not enable controllers for its children.** systemd
   enables `memory` and `pids` in a slice's `cgroup.subtree_control` only
   while one of its own units needs them, so `hearth-host` refused to start a
   machine ("must already delegate memory and pids"). `deploy/nixos/host.nix`
   defines the same slice and has the same gap. The bridge adds
   `hearth-jail-anchor.service`: a `sleep infinity` unit in `hearth.slice`
   with both accounting settings. **Open:** fold an equivalent into
   `deploy/nixos/host.nix` and the install procedure. **Done 2026-11-23:**
   `deploy/nixos/host.nix` and `real-stack-host.md` install
   `hearth-jail-anchor.service`, and the preflight checks that the jail
   parent enables both controllers. A delegated unit (`Delegate=`,
   `DelegateSubgroup=`) was tried and set aside: systemd 257 made `memory`
   and `pids` available in it but enabled neither for its children.

### Nested virtualization only (not needed on a real host)

- **Ubuntu 26.04's kernel will not direct-boot in QEMU.** `/boot/vmlinuz`
  is a systemd-stub image whose `.linux` section is an EFI zboot kernel, and
  libguestfs appliances built from it hang before printing anything. The
  bridge unwraps the plain arm64 Image (`staging/unwrap-kernel.py`) and
  builds the appliance with `SUPERMIN_KERNEL`.
- **virtio MSIs through the GICv3 ITS hang nested guests.** With any
  virtio-scsi disk, the appliance stalled during device probing. With
  `its=off` (or `pci=nomsi`) it boots. The bridge diverts
  `/usr/bin/qemu-system-aarch64` to a wrapper that adds `its=off`
  (`staging/qemu-its-off.sh`). Firecracker is not affected.
- **`/tmp` is RAM-backed on Ubuntu 26.04**, so staging lives in `/var/tmp`.

### After the Mac restarted (2026-10-22)

- **The LaCie took minutes to mount.** The VM was writing to it at the
  restart, so macOS checked the exFAT volume first. The login agent now waits
  up to 30 minutes, takes a lock (two overlapping `hdiutil attach` calls failed
  with "Resource temporarily unavailable"), and retries the attach.
- **Lima rotates the VM's SSH host keys on every boot.** It gives the VM a new
  cloud-init instance-id each boot, and cloud-init then regenerated the keys.
  The control plane pins its host's key, so after the restart every host call
  failed with "REMOTE HOST IDENTIFICATION HAS CHANGED". Now
  `/etc/cloud/cloud.cfg.d/99-hearth-keep-host-keys.cfg` sets
  `ssh_deletekeys: false`. The pin was updated once by hand
  (`hosts.ssh_host_key`), after checking the new key from the VM's own
  `/etc/ssh` over Lima's SSH. **Hearth gap:** there is no command to re-pin a
  host key after a verified rotation.
- **Machine state after a host restart.** The control plane still listed
  `dev` as running after its VMM died with the VM. A `stop` through the API
  reconciled it (`last_stop: crashed`). **Hearth gap:** no reconciler corrects
  `machines.state` on its own after a host restart (known from the
  architecture review).

### Other

- The ChatGPT bridge passed responses on without a `content-type`, so Hearth
  read a streamed reply as one JSON document ("expected value at line 1
  column 1"). The bridge now labels successful streamed replies
  `text/event-stream`.

## Verified on the bridge (2026-10-22)

- Image `ubuntu` imported through the jailed appliance path.
- Machine `dev` (2 vCPU, 1 GiB) created in 50 s and booted in 26 s.
- A thread on `dev`, using the owner's ChatGPT plan (`gpt-6.1-sol`), ran
  `uname -r`, `write_file` and `bash` as the owner's own account and
  answered correctly: 4 model calls, 3 tool calls, `turn.completed`.
- Not run here: `scripts/smoke-slice1.sh`, reboot persistence of a running
  machine, and clones or resizes.
