# A guest booted with the vsock device (2026-10-21)

**Asked:** boot a guest with the vsock device in `fcnest`, using only what
is already there (no downloads), and report what works.

**Result: 31 of 31 checks passed, in two scripts.**

- The Mac's nested KVM runs Firecracker's vsock device.
- The host reaches the guest's sshd over vsock through hearth-host's own
  `machine connect` and through the control plane's `rpc` route.

**Two gaps:**

1. **Long machine names can't be reached in a jail.** The socket path is
   too long for names over 16 characters with the default jail base, or
   over 18 with a base as long as `/srv/hearth-jail`. Hearth allows names
   of up to 40.
2. **The Ubuntu image has no vsock listener.** This was already known. The
   unit pair used here works on it.

## Where and with what

- **fcnest:**
  - Lima 2.2.0 (`vz`, aarch64) on an Apple M4 (macOS 26.5.1);
  - host kernel 6.8.0-147-generic;
  - KVM started at EL2 with GICv3.
- **Firecracker v1.17.0**, unjailed, as root. SHA-256 `fe726e0b…756c`.
- **The guest:**
  - Firecracker's CI kernel 6.1.188 (`~/fc/vmlinux`, `25f2fc70…1cd9`);
  - its Ubuntu 24.04 CI image (`~/fc/rootfs.squashfs`, `4030e183…b7b8`),
    booted from the read-only squashfs in place;
  - 1 vCPU and 256 MiB.
  - Nothing was downloaded or copied.
- **hearth-host** is the binary from the 2026-10-20 whole-workspace build
  (`3129bdc3…180e4`), copied aside for the run.
  - It depends only on `serde` and `serde_json`.
  - `crates/hearth-host` has not changed since ebd46b7, and the binary was
    built after it.
  - It was not rebuilt, because another session was running mutant builds
    in fcnest at the same time.
- **Disk:** 1,273 MB free before, 1,272 MB after.

### What differs from a Hearth machine

| | A Hearth machine | Here | Why |
|---|---|---|---|
| Root disk | Writable ext4 on a ZFS zvol | The image's read-only squashfs | Creating a machine needs the filesystem appliance. Also, no copy fits in 1.3 GB. |
| Network | TAP `eth0` | None | The guest is reached over vsock alone, and set up over its serial console. |
| Machine record | Written by `machine create` | Written by hand, in `model.rs`'s format | Same as the root disk. |
| VMM | Under the jailer | Unjailed, hearth-host's direct mode | The jailer path needs the appliance (systemd 257+). |
| vsock listener | The NixOS image's unit | The same unit pair, written to `/run` at runtime | The Ubuntu image has none. |

**Kept as Hearth does it:**

- the boot arguments `console=ttyS0 reboot=k panic=1`;
- the vsock device: guest CID 3, its socket next to the API socket;
- in `run_hearth_connect.py`, Firecracker started with
  `--api-sock <machine dir>/api.sock --config-file <machine dir>/vm.json`.

## `run_boot.py`: Firecracker's vsock device, 14/14

| Check | Seen |
|---|---|
| Boots to a root shell on the serial console | 10.3 s. The kernel logs `NET: Registered PF_VSOCK protocol family`, and `/dev/vsock` exists. |
| `CONNECT 22` before anything listens | Refused. This is the negative control. |
| `CONNECT 22` once `sshd-vsock.socket` runs | `OK 1073741825`, then `SSH-2.0-OpenSSH_9.6p1 Ubuntu-3ubuntu13.19` |
| `CONNECT 2222` | Refused |
| ssh login over vsock (`relay.py`, the same handshake as `vsock::connect`) | 0.48 s. The host key is pinned to the image's ed25519 key, and the boot id matches the serial console's. |
| Two sessions at once, each sleeping 5 s | 5.55 s in all (one after the other would take at least 10 s) |
| 8 MiB through ssh | SHA-256 matches |
| `poweroff` in the guest | Firecracker exits 0 after 1.5 s |
| Second boot | 10.8 s. Nothing listens any more: the units in `/run` are gone. |

**Also seen:**

- **The socket file outlives Firecracker.** A boot with the old file in
  place fails with `Address in use (os error 98)`. hearth-host deletes the
  file before every boot (`host.rs`), and this shows why that is needed.
- **`ss -l --vsock` in the guest listed nothing,** even while sshd answered
  on port 22. The likely cause is a kernel built without vsock diagnostics;
  that was not checked. On this kernel, `ss` cannot show a vsock listener.

An earlier version of this script, before the shared code moved to
`guestlib.py`, also passed 14 of 14. Its output was not kept.

## `run_hearth_connect.py`: hearth-host's own path, 17/17

### Direct mode, one hand-written machine record `vs1`

| Check | Seen |
|---|---|
| `machine connect vs1 22` before boot | `machine vs1 is not running`, exit 1 |
| `machine show vs1` after boot | `{"state": "running", "pid": <Firecracker's pid>}`. hearth-host found the VMM by its command line. |
| `machine connect` before the guest listens | `the guest is not listening on vsock port 22` |
| ssh through `machine connect vs1 22` | 1.17 s; pinned host key, same boot id |
| ssh through `rpc` with `SSH_ORIGINAL_COMMAND="connect vs1 22"` (the control plane's route) | 0.34 s; pinned host key, same boot id |
| `rpc` with `connect vs1 2222`, `connect vs1 22; id`, `connect ../vs1 22` | All refused (port not open, unknown command, invalid name) |
| `machine connect vs1 2222` (the operator's command, any port) | `not listening on vsock port 2222` |
| 8 MiB through hearth-host's relay | SHA-256 matches |
| Two sessions at once through `rpc` | 5.51 s |
| `poweroff` in the guest | Firecracker exits |

### Jailed layout

Nothing was booted here. A stand-in process held each machine's API socket
path on its command line, so hearth-host counted the machine as running and
tried to connect. The state root was `/tmp/hearth-vsk`, the same length as
the default `/var/lib/hearth`.

| Jail base | Name length | Socket path (bytes) | hearth-host |
|---|---|---|---|
| default `<root>/jails` | 16 | 107 | `No such file or directory`: the path is addressable, and nothing listens |
| default | 17, 18, 19, 40 | 109, 111, 113, 155 | `path must be shorter than SUN_LEN (is the machine running?)` |
| 16 characters, like `/srv/hearth-jail` | 16, 17, 18 | 102, 104, 106 | `No such file or directory` |
| 16 characters | 19, 40 | 108, 150 | `path must be shorter than SUN_LEN` |

## Finding 1: in a jail, long machine names can't be reached over vsock

In a jail, the host reaches the guest's socket at:

```text
<jail base>/firecracker/<name>/root/var/lib/hearth/machines/<name>/vsock.sock
```

**Why the limit.**

- The name appears twice.
- A Unix socket path holds at most 107 bytes (`sun_path` is 108 with its
  NUL).
- **With the default base**, the path is 75 bytes plus twice the name, so
  the longest name that fits is 16.
- **With `/srv/hearth-jail`** (from `docs/operations/real-stack-host.md`),
  it is 70 plus twice the name, so 18.
- `names::MAX_NAME_LEN` is 40.

**What breaks.**

- Inside the jail, Firecracker binds the short inner path, so such a
  machine would still boot. Only the host side fails:
  - `machine connect`;
  - `rpc` with `connect`;
  - with `guest_route = "host"`, every way the control plane reaches the
    machine: the tunnel, the terminal, agent tool calls and durable checks.
- **The error points the wrong way.** It ends "(is the machine running?)".

**Not fixed here.** Possible fixes:

- **Connect through a short path to the socket's directory,** such as
  `/proc/self/fd/<n>/vsock.sock` from an opened directory. This works for
  any jail base.
- **Put the socket at a short path at the jail root.**
- **Cap machine names at 16.**

Direct mode is not affected at the default root: its path is
`/var/lib/hearth/machines/<name>/vsock.sock`, 76 bytes for a 40-character
name.

## Finding 2: the Ubuntu image has no vsock listener

This was already known ([nixos-durable-vsock](../nixos-durable-vsock-2026-10-20/README.md),
"Not covered"). After a reboot, nothing listened, as expected.

**The unit pair used here works on Ubuntu 24.04:**

- **Socket:** `ListenStream=vsock::22`, `Accept=yes`.
- **Service:**
  - `ExecStart=-/usr/sbin/sshd -i -f /etc/ssh/sshd_config`;
  - `StandardInput=socket`, `StandardError=journal`;
  - plus `RuntimeDirectory=sshd` and `RuntimeDirectoryPreserve=yes`. OpenSSH
    needs `/run/sshd`, which Ubuntu's `ssh.service` makes. This was not
    tried without it.

For Hearth, the pair has to ship in the image, or be written by
hearth-host when it personalizes the machine.

## Not covered

- **The machine lifecycle itself:** the jailer, the filesystem appliance,
  ZFS zvols, TAP networking, and `machine start`/`stop`. They need the
  appliance (systemd 257+), so they belong to the real-stack gate.
- **The NixOS image's own unit.** Building that image needs the Nix
  builder.
- **x86_64 and real hardware.** This ran under nested virtualization on an
  M4.
- **A real forced-command login.** `rpc` ran locally with
  `SSH_ORIGINAL_COMMAND` set, not under the control plane's SSH login to
  a host.
- **Hearth's certificate login over vsock.** The test key was authorized
  directly.

## Running it

On fcnest, from a directory outside `~/hearth`: the VM sync deletes extra
files there.

```bash
sudo python3 run_boot.py <work dir>
```

```bash
sudo python3 run_hearth_connect.py <work dir> <hearth-host binary>
```

**They need:**

- `/usr/local/bin/firecracker`;
- `~/fc/vmlinux` and `~/fc/rootfs.squashfs`.

**Safety.** Both refuse to start beside another Firecracker, or with under
1,000 MB of disk or 700 MB of RAM free. The jailed-layout part uses
`/tmp/hearth-vsk`, and refuses to start if it or `/tmp/hearth-jail`
already exists.

**`run/`** holds:

- the results (`results-boot.json`, `results-hearth.json`);
- the serial console logs;
- a VM config;
- the final machine record;
- the pinned host key.
