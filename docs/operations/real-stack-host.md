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
once. The install adds a locked account for the filesystem helper and
`hearth-jail-anchor.service`.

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
| A reserved numeric ID range: 1999999 to 2065536 by default | The filesystem helper runs as 1999999. systemd refuses a `User=` with no account, so 1999999 has exactly one: the install's locked, login-less `hearth-fs`. The jail slots take 2000000 onward. No other account, group or subordinate range may use the range. |

**Distributions.** Any distribution that passes the preflight will do. Check
the systemd version on the exact release.

- **Ubuntu 26.04 LTS.** ZFS is in the kernel (`zfsutils-linux`).
- **Debian 13.** systemd 257. ZFS comes from `contrib` through DKMS.
  Install packages without recommends: with them, `libguestfs-tools` also
  pulls a newer kernel, which would change the kernel under DKMS ZFS before
  the reboot test.
- **NixOS is not ready for this yet.** Its `/usr/bin` holds only `env`, and
  `deploy/nixos` does not yet provide the appliance or those links. That is
  follow-up work. It does create the helper account and the anchor unit.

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

**A qualification run fails closed.** A missing input or precondition is a
failure, never a skip:

- Pass `--qualify` to both the preflight and the smoke.
- Run every C02 step.
- If anything is missing or was not run, the host is not qualified. A run
  without `--qualify` is a capability check only.

1. **Preflight.** Run `scripts/gate-host-preflight.sh` as root and share its
   output. Stop on any FAIL. With `--qualify`, every WARN is a FAIL instead.
   That includes nested virtualization, an unknown virtualization identity,
   an unidentified OS and a missing capacity margin.
   - On a nested VM, a qualification run names its type: `--qualify
     --vm-type ID` (see [Qualified nested VM types](#qualified-nested-vm-types)).
     The first gate run of a new type adds `--candidate`.
   - Before the install it checks the host itself; the account, appliance
     and anchor checks fail there as expected.
   - After the install, load `/etc/hearth/host.env` first, so it checks the
     installed paths:

     ```bash
     sudo bash -c 'set -a; . /etc/hearth/host.env; set +a; bash scripts/gate-host-preflight.sh'
     ```
2. **Before installing anything, a list of what would be installed.** It
   names each item, where it comes from and its size, and waits for an OK.
   - **Distribution packages.** The exact list and sizes come from the
     package manager on the host (for example `apt-get --print-uris`):
     - `python3-guestfs`;
     - `libguestfs-tools` (it has `libguestfs-make-fixed-appliance`);
     - QEMU for x86_64;
     - `nftables`, and ZFS userland, if missing.

     On Debian 13 x86_64 the set without recommends was 161 packages,
     58.3 MB, about 272 MiB installed (2026-11-23).
   - **`firecracker-v1.17.0-x86_64.tgz`**, 7,464,385 bytes, from the
     Firecracker v1.17.0 GitHub release, checked against its `.sha256.txt`.
     It holds `firecracker` and the same-version `jailer`.
   - **Guest kernel `vmlinux-6.1.155`**, 44,279,576 bytes, and
     **`ubuntu-24.04.squashfs`**, 107,986,944 bytes, from
     `s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.15/x86_64/`.
   - **Building `hearth-host` and `hearth-fs-worker`** as static musl
     binaries, so the host needs no Rust toolchain at run time. Either:
     - on the Mac side, with `rust-std-1.99.1-x86_64-unknown-linux-musl`
       (41,325,128 bytes, from static.rust-lang.org) in `fcnest`; or
     - on the host itself with a minimal rustup toolchain and the musl
       target, removed afterwards. The 2026-11-23 run did this, because the
       Mac was below its build floor.
3. **Install. Nothing outside these paths changes.**

   | What | Where |
   |---|---|
   | packages | the package manager |
   | `firecracker`, `jailer`, `hearth-host` | `/usr/local/bin` (root 0755) |
   | the worker and the libguestfs helper | `/usr/local/libexec/hearth/` |
   | the fixed appliance (`kernel`, `initrd`, `root`), built locally | `/usr/local/lib/hearth/appliance` |
   | the runtime manifest: `/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`, one per line | `/usr/local/lib/hearth/filesystem-runtime` |
   | the jail base | `/srv/hearth-jail` |
   | the cgroup parent for jailed VMMs, with `memory` and `pids` | `/etc/systemd/system/hearth.slice` |
   | the unit that keeps `memory` and `pids` enabled in that slice, enabled | `/etc/systemd/system/hearth-jail-anchor.service` |
   | the filesystem helper's account, UID and GID 1999999 | `hearth-fs` in `/etc/passwd` and `/etc/group` |
   | the `HEARTH_*` settings for these paths | `/etc/hearth/host.env` |
   | images | `/var/lib/hearth-gate/images` |

   **The helper's account.** `hearth-host` refuses filesystem work without
   it, before taking any disk:

   ```bash
   groupadd --system -g 1999999 hearth-fs
   ```

   ```bash
   useradd --system -u 1999999 -g 1999999 -M -d /nonexistent -s /usr/sbin/nologin hearth-fs
   ```

   **`hearth.slice` and its anchor.** systemd enables a slice's controllers
   for its children only while one of its own units needs them, and Hearth
   does not enable controllers. The anchor is that unit:

   ```ini
   # /etc/systemd/system/hearth.slice
   [Unit]
   Description=Hearth machines

   [Slice]
   MemoryAccounting=yes
   TasksAccounting=yes
   ```

   ```ini
   # /etc/systemd/system/hearth-jail-anchor.service
   [Unit]
   Description=Keep memory and pids enabled in hearth.slice for jailed VMMs

   [Service]
   Slice=hearth.slice
   ExecStart=/usr/bin/sleep infinity
   MemoryAccounting=yes
   TasksAccounting=yes
   Restart=always
   DynamicUser=yes
   NoNewPrivileges=yes
   PrivateNetwork=yes

   [Install]
   WantedBy=multi-user.target
   ```

   ```bash
   systemctl daemon-reload && systemctl enable --now hearth-jail-anchor.service
   ```

   **`/etc/hearth/host.env`.** `hearth-host`'s built-in defaults are
   `/usr/libexec` and `/etc/hearth` paths. These settings point it at the
   paths above:

   ```sh
   HEARTH_FIRECRACKER=/usr/local/bin/firecracker
   HEARTH_JAILER=/usr/local/bin/jailer
   HEARTH_JAIL_BASE=/srv/hearth-jail
   HEARTH_JAIL_UID_BASE=2000000
   HEARTH_JAIL_GID_BASE=2000000
   HEARTH_JAIL_CGROUP_PARENT=hearth.slice
   HEARTH_BLOCK_DISCARD=1
   HEARTH_FILESYSTEM_RUNTIME=/usr/local/lib/hearth/filesystem-runtime
   HEARTH_FILESYSTEM_WORKER=/usr/local/libexec/hearth/hearth-fs-worker
   HEARTH_FILESYSTEM_RUNNER=/usr/local/libexec/hearth/hearth-filesystem-helper.py
   HEARTH_FILESYSTEM_APPLIANCE=/usr/local/lib/hearth/appliance
   HEARTH_FILESYSTEM_UID=1999999
   HEARTH_FILESYSTEM_GID=1999999
   ```
4. **The smoke.** Run `scripts/smoke-slice1.sh` as root in jailed mode, with
   `/etc/hearth/host.env` loaded (`set -a; . /etc/hearth/host.env; set +a`).
   It covers:
   - boot and certificate login;
   - a second principal refused;
   - stop/start keeping data and address;
   - resize;
   - clone isolation (data, address, machine-id, host keys, certificates);
   - a killed VMM detected and its TAP removed;
   - deletion.

   It makes its own pool and removes what it can prove it owns.

   With `--qualify`, the smoke refuses to start without the NixOS pair
   (`--nixos-kernel`, `--nixos-rootfs-ext4`). Without that flag, it skips the
   NixOS machines when they are not given.
5. **C02 steps the smoke does not cover.** A qualification run does both.
   - **A controlled host reboot.** A kept machine writes and syncs a marker.
     `systemctl reboot`, then reconnect, import the pool, start the machine,
     and the marker must be there.
   - **A killed filesystem helper** must block disk writers until
     `hearth-host filesystem reconcile`.
6. **Evidence.** It goes to `docs/verification/real-stack-gate-<date>/`:
   commands, output, versions, the host's `systemd-detect-virt`, and the
   preflight. Then a list of what is left installed, with removal commands.
   After a passing candidate run, commit its registry entry with it.

## Qualified nested VM types

Hosted Hearth runs on nested-virtualization cloud VMs (decisions H-4 to H-6
in [hosting](../decisions/hosting.md)). A provider and VM type are qualified
when the preflight, the smoke and both C02 steps passed on that type and the
run's evidence is committed. `docs/verification/qualified-vm-types.json`
lists those types; it starts empty.

- **A new type's first run** uses `--qualify --vm-type ID --candidate` on the
  preflight. Every other warning still fails. The virtualization check passes
  as a candidate, and the run qualifies nothing yet. The preflight prints an
  `INFO  identity:` line: `virt`, DMI `sys_vendor` and `product_name`,
  `vcpus` and `memory_mib`.
- **When the whole run passed,** add an entry built from that line, in the
  same commit as the evidence. `memory_mib_min` is a little below the
  reported `memory_mib`, since MemTotal varies slightly between boots:

  ```json
  {"types": {"example-e8-16-us-east": {
    "provider": "Example Cloud", "vm_type": "e8-16", "location": "us-east",
    "virt": "kvm", "sys_vendor": "Example", "product_name": "Example VM",
    "vcpus": 8, "memory_mib_min": 15800,
    "evidence": "docs/verification/real-stack-gate-<date>/README.md"}}}
  ```

  The `qualified-vm-types-guard` commit hook
  (`scripts/qualified_vm_types.py check`) refuses an entry whose evidence is
  not in the same commit, and a malformed registry.
- **Later runs on that type** use `--qualify --vm-type ID`. They pass when
  the host's identity matches the entry (`virt`, `sys_vendor`,
  `product_name` and `vcpus` exactly, memory at least `memory_mib_min`) and
  the evidence is in the tree. `--candidate` is refused for a registered
  type.

The match catches a wrong `--vm-type`. It does not authenticate the provider:
the VM reports these values itself.

**Not done there:**

- no change to existing pools, datasets, firewall rules or other nftables
  tables;
- no opened ports;
- no packages beyond the list;
- no persistent services besides `hearth.slice` and
  `hearth-jail-anchor.service`.
