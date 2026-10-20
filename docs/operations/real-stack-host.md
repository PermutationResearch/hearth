# A host for the real-stack gate

The gate (plan item C02) boots real Hearth machines: KVM, Firecracker under
its jailer, ZFS, and the libguestfs filesystem appliance, on x86_64. This
page says what the host needs, how Claude connects to it, and what runs
there. `scripts/gate-host-preflight.sh` checks a host against it without
changing anything.

## The host

Dedicated and disposable, not production. The gate runs as root. It creates
a file-backed ZFS pool, TAP devices, nftables tables named `hearth*`,
transient systemd units and a `hearth.slice` cgroup, and it reboots the host
once.

| Need | Why |
|---|---|
| x86_64, bare metal or a VM with nested virtualization; `/dev/kvm` works | Firecracker needs KVM. The gate is defined on x86_64. |
| systemd 257 or later | The filesystem appliance runs in a unit with `PrivatePIDs=yes` (added in 257). |
| cgroup v2, with `memory` and `pids` delegated by `system.slice` | The appliance and the jailed VMMs are limited by them. |
| A conventional `/usr` layout: `/usr/bin/{systemd-run,systemctl,python3,mknod,kill}`, root-owned all the way up | `hearth-host` runs these exact paths and checks their ownership. |
| OpenZFS kernel module and `zfs` / `zpool` | Machine disks are ZFS volumes and clones. |
| `iproute2` (with `-j`), `nftables`, `jq`, `openssh-client`, `curl`, `python3` | TAP setup and isolation; the smoke script. |
| 4 or more CPUs, 8 GiB RAM or more, 40 GiB or more free on `/var/lib` (SSD) | The smoke refuses to start with less than 16 GiB free. A guest and the appliance's QEMU (512 MiB) run at once. |
| Outbound HTTPS to github.com, s3.amazonaws.com and the distribution mirror | Or the artifacts are copied over SSH. |
| A free numeric ID range: 1999999 to 2065536 by default | The filesystem helper runs as 1999999 and jail slots from 2000000. No account may own them. |

**Distributions.** Any distribution that passes the preflight will do. Check
the systemd version on the exact release.

- **Ubuntu 26.04 LTS.** ZFS is in the kernel (`zfsutils-linux`).
- **Debian 13.** systemd 257. ZFS comes from `contrib` through DKMS.
- **NixOS is not ready for this yet.** Its `/usr/bin` holds only `env`, and
  `deploy/nixos` does not yet provide the appliance or those links. That is
  follow-up work.

## How Claude connects

1. **The key.** Claude made a key for this gate on the Mac:
   `~/.ssh/hearth_gate_ed25519`, fingerprint
   `SHA256:AxGL2nJ68K3HWzIrJWENotX1e8FG0nIzE6Heaeeq+oQ`. Add this line to
   `~/.ssh/authorized_keys` of root, or of a user with passwordless sudo:

   ```text
   ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEh1BPHppUtNWF4eNHI2KbCglQDUosckogjq7SxP4yIS hearth-gate claude-code 2026-10-20
   ```

   You can prefix it with `from="<your public IP>"`.
2. **What to send Claude:**
   - the address and SSH port;
   - the user name;
   - the host key fingerprint:

     ```bash
     ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
     ```

   Claude checks the fingerprint on first connection instead of trusting it
   blindly. The connection uses its own known-hosts file:

   ```bash
   ssh -i ~/.ssh/hearth_gate_ed25519 -o StrictHostKeyChecking=yes -o UserKnownHostsFile=~/.ssh/hearth_gate_known_hosts -p PORT USER@HOST
   ```

   Files go over the same connection (`scp`/`rsync`).
3. **Afterwards.** Remove the key line from the host. Claude deletes the key
   pair and the known-hosts file on the Mac.

## What runs there, in order

1. **Preflight.** Run `scripts/gate-host-preflight.sh` and share its output.
   Stop on any FAIL.
2. **Before installing anything, a list of what would be installed.** It
   names each item, where it comes from and its size, and waits for an OK.
   - **Distribution packages.** The exact list and sizes come from the
     package manager on the host (for example `apt-get --print-uris`):
     - `python3-guestfs`;
     - `libguestfs-tools` (it has `libguestfs-make-fixed-appliance`);
     - QEMU for x86_64;
     - ZFS userland, if missing.

     On Ubuntu 24.04 arm64 the same set was 97 packages, 38.9 MB, about
     207 MiB installed.
   - **`firecracker-v1.17.0-x86_64.tgz`**, 7,464,385 bytes, from the
     Firecracker v1.17.0 GitHub release, checked against its `.sha256.txt`.
     It holds `firecracker` and the same-version `jailer`.
   - **Guest kernel `vmlinux-6.1.155`**, 44,279,576 bytes, and
     **`ubuntu-24.04.squashfs`**, 107,986,944 bytes, from
     `s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.15/x86_64/`.
   - **On the Mac side.** `rust-std-1.99.1-x86_64-unknown-linux-musl`,
     41,325,128 bytes, from static.rust-lang.org, added in `fcnest`. It
     cross-builds `hearth-host` and `hearth-fs-worker` as static binaries,
     so the host needs no Rust toolchain.
3. **Install. Nothing outside these paths changes.**

   | What | Where |
   |---|---|
   | packages | the package manager |
   | `firecracker`, `jailer`, `hearth-host` | `/usr/local/bin` (root 0755) |
   | the worker and the libguestfs helper | `/usr/local/libexec/hearth/` |
   | the fixed appliance (`kernel`, `initrd`, `root`), built locally | `/usr/local/lib/hearth/appliance` |
   | the jail base | `/srv/hearth-jail` |
   | the cgroup parent for jailed VMMs, with `memory` and `pids` | `/etc/systemd/system/hearth.slice` |
   | images | `/var/lib/hearth-gate/images` |
4. **The smoke.** Run `scripts/smoke-slice1.sh` as root in jailed mode,
   with the `HEARTH_*` settings for the jailer and the appliance. It covers:
   - boot and certificate login;
   - a second principal refused;
   - stop/start keeping data and address;
   - resize;
   - clone isolation (data, address, machine-id, host keys, certificates);
   - a killed VMM detected and its TAP removed;
   - deletion.

   It makes its own pool and removes what it can prove it owns.
5. **C02 steps the smoke does not cover.**
   - **A controlled host reboot.** A kept machine writes and syncs a marker.
     `systemctl reboot`, then reconnect, import the pool, start the machine,
     and the marker must be there.
   - **A killed filesystem helper** must block disk writers until
     `hearth-host filesystem reconcile`.
6. **Evidence.** It goes to `docs/verification/real-stack-gate-<date>/`:
   commands, output, versions, the host's `systemd-detect-virt`, and the
   preflight. Then a list of what is left installed, with removal commands.

**Not done there:**

- no change to existing pools, datasets, firewall rules or other nftables
  tables;
- no opened ports;
- no packages beyond the list;
- no persistent services besides `hearth.slice`.
