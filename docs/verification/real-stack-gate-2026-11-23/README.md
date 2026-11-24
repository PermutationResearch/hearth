# Real-stack gate on a disposable x86_64 VM (2026-11-23)

The owner approved, step by step: the install list, building on the VM, two
host deviations, the slice-1 smoke, the C02 steps and one host reboot. The
host was a disposable cloud VM, to be deleted after the run.

**Result.**

- **Install and preflight: passed.** After install, 41 PASS, 0 FAIL, 1 WARN.
  The WARN is that nested virtualization cannot qualify a physical host.
- **Slice-1 smoke: failed** on `30f993f2` at the first `machine stop`. Two
  stop defects on x86_64 cause it (findings 3 and 4). Before the stop it
  passed:
  - image import through the jailed appliance;
  - create, boot, hostname and guest clock;
  - certificate login, and refusal of another principal;
  - both RPC checks.

  It did not reach a clean stop/start, resize, clone isolation, crash
  detection or delete.
- **C02, killed filesystem helper: passed.** A helper killed mid-import
  blocks every disk writer. Reconcile is refused in the same boot. After
  the reboot, `filesystem reconcile` and `image recover` clear it, and a new
  import runs.
- **C02, controlled host reboot: passed.** A running machine's synced marker
  survived `systemctl reboot`. The pools were imported at boot, and the
  machine came back as `stopped (crashed)` and started again.

Qualification is **not established**. The host is a nested VM, the smoke
did not pass, and two host deviations (below) were needed to get this far.

## Host

| | |
|---|---|
| Machine | Cloud VM, 4 vCPUs, 16 GiB, 80 GB disk, nested virtualization (`systemd-detect-virt`: `google`) |
| OS | Debian 13, kernel `6.12.117+deb13-cloud-amd64` (unchanged by the install) |
| systemd | 257 (`257.13-1~deb13u1`) |
| ZFS | `zfs-2.3.9-0+deb13u1` (DKMS) |
| QEMU / libguestfs | 10.0.13 / 1.54.1, from Debian |
| Firecracker / jailer | v1.17.0. The release tarball's SHA-256 `06094a11…ade558` matches its `.sha256.txt` |
| Guest images | `vmlinux-6.1.155` (`e20e46d0…d4f2`), `ubuntu-24.04.squashfs` (`68321e04…244f`), Firecracker CI v1.15 |
| Hearth | `30f993f2`, static musl `hearth-host` (`f67c05b6…ca24`) and `hearth-fs-worker` (`7e34ad50…9b9d`) |

## Order of events, with logs

1. [Preflight before install](logs/01-preflight-before-install.txt): 5 FAIL,
   all for software not yet installed.
2. [Package plan](logs/02-apt-plan.txt):
   - Without recommends: 161 packages, 58.3 MB.
   - With recommends: 465 packages, which pull `linux-image` 6.12.118. That
     would change the kernel under DKMS ZFS before the reboot test, so
     recommends were not used.
3. [apt install](logs/03-apt-install.txt) and
   [Firecracker and images](logs/04-firecracker-and-images.txt).
4. **The build ran on the VM.** The Mac was below its 4 GiB build floor.
   - [Rust 1.99.0 minimal + musl](logs/05-rust-toolchain.txt), installed in
     the unprivileged user's home.
   - The [build](logs/06-build.txt) took 24 s. Both binaries are
     `statically linked` with no `INTERP` segment.
5. [Install](logs/07-install-hearth.txt) (script:
   [gate_install_hearth.sh](scripts/gate_install_hearth.sh)):
   - Files go to the runbook's paths, with the `HEARTH_*` overrides in
     `/var/lib/hearth-gate/host.env`.
   - The fixed appliance was built with `libguestfs-make-fixed-appliance`
     (4 s), and `libguestfs-test-tool` passed against it (8 s).
6. [Preflight after install](logs/08-preflight-after-install.txt): 0 FAIL.
7. **Smoke 1** ([log](logs/09-smoke1-appliance-user.log)): finding 1. Its
   state was kept by the smoke's fail-closed cleanup, and reconciled after
   the reboot.
8. **Smoke 2** ([log](logs/10-smoke2-slice-delegation.log)), with the
   `hearth-fs` account: the image import passed, then finding 2 stopped it.
   It cleaned up after itself.
9. **Smoke 3** ([log](logs/11-smoke3-stop.log)), with the anchor: everything
   up to `machine stop` passed, then findings 3 and 4 stopped it.
10. Diagnostics:
    - [Cgroup race](logs/12-diag-stop-cgroup-race.log)
      ([script](scripts/diag-stop.sh));
    - [poweroff on x86_64](logs/13-diag-poweroff.log)
      ([script](scripts/diag-poweroff.sh)).
11. **C02 before the reboot** ([log](logs/14-c02-pre-reboot.log),
    [script](scripts/c02-pre.sh)): killed helper, and the kept machine
    `keeper` with its marker. The repository copy of this log replaces the
    helper's operation nonce with `<helper-nonce>`, which gitleaks reads as
    an API key. Otherwise it is verbatim.
12. **One reboot:** requested 22:43:02Z. The new boot was up 22:43:17Z, and
    SSH answered at 22:43:39Z.
13. **C02 after the reboot** ([log](logs/15-c02-post-reboot.log),
    [script](scripts/c02-post.sh)).
14. [Cleanup](logs/16-cleanup.log) ([script](scripts/gate-cleanup.sh)).
    - Smoke 1's retained state needed reconcile and recover first; then it
      was removed.
    - All test pools, roots and the test CA were removed.
    - No TAPs, `hearth*` nftables tables, VMMs or appliance processes remain.

## Findings

1. **The helper UID needs an account. Known, still open.**
   - systemd 257 refuses `User=1999999` with no user record
     (`status=217/USER`, "Failed to determine user credentials: No such
     process"). A no-op `systemd-run -p User=1999999 /usr/bin/true`
     reproduces it, and `User=65534` passes.
   - `docs/operations/mac-bridge-host.md` (item 2) records the same on
     systemd 259, and leaves the fix as an owner decision.
   - `scripts/gate-host-preflight.sh` and `real-stack-host.md` still require
     that range to be account-free.
   - **Deviation here:** a locked, login-less system account `hearth-fs`
     (1999999:1999999). With it, the preflight's ID-range check would now
     FAIL.
2. **`hearth.slice` must already enable controllers for its children.
   Known, still open.**
   - An empty slice's `cgroup.subtree_control` is blank, so the first start
     failed: "must already delegate memory and pids".
   - mac-bridge-host.md item 3 records it. `deploy/nixos/host.nix` has the
     same gap.
   - **Deviation here:** a transient `hearth-jail-anchor.service` (`sleep
     infinity` in `hearth.slice` with memory and task accounting). It was
     re-created after the reboot.
3. **New: on x86_64 a guest poweroff does not end Firecracker.**
   - `machine stop` sends the forced root `systemctl poweroff`. The guest
     goes down: ssh exits 0, and port 22 closes.
   - The Firecracker process was still running 40 s later. So every stop
     waits out `stop_timeout` (30 s), then sends SIGKILL.
   - Seen in smoke 3, both diagnostics and the cleanup: every stop took
     30 s.
   - Development ran on aarch64, where a guest poweroff (PSCI) ends the VMM.
   - **Untested hypothesis:** Firecracker exits on x86 CPU reset, so a guest
     reboot or the `SendCtrlAltDel` action may give a clean stop. The
     diagnostic's attempt sent the action to the vsock socket instead of the
     API socket (`http 000`), so it says nothing.
4. **New: after SIGKILL, the jail cgroup check races the last VMM thread.**
   - `stop` sees the leader as dead once its cmdline is empty (a zombie).
     It then reads `cgroup.events` once.
   - Measured, sampling every 20 ms:
     - at the end of `stop_timeout`, the leader is a zombie, with 1 thread
       still in the cgroup;
     - `hearth-host` failed with "jail m1 still has cgroup processes;
       reconciliation required" 32 ms later;
     - the cgroup read `populated 0` 39 ms after that.
   - A second `stop` succeeds, but it records the machine as `crashed`
     instead of `forced`.
   - Seen in smoke 3, `diag-stop`, and the cleanup of `keeper`.
5. **The runbook's install table disagrees with the code defaults.**
   - The table says `/usr/local/libexec/hearth/` and
     `/usr/local/lib/hearth/appliance`.
   - `hearth-host` defaults to `/usr/libexec/hearth-fs-worker`,
     `/usr/libexec/hearth-filesystem-helper.py`, `/usr/lib/guestfs/appliance`
     and `/etc/hearth/filesystem-runtime`.
   - This run used the runbook paths and set every `HEARTH_FILESYSTEM_*` in
     `host.env`.

## Left installed at the end of the run

| What | Remove with |
|---|---|
| 161 packages (`qemu-system-x86 nftables libguestfs-tools python3-guestfs` and their dependencies) | `apt-get purge qemu-system-x86 nftables libguestfs-tools python3-guestfs && apt-get autoremove --purge` |
| `/usr/local/bin/{firecracker,jailer,hearth-host}`, `/usr/local/libexec/hearth/`, `/usr/local/lib/hearth/` | `rm -rf` those paths |
| `/srv/hearth-jail` (only an empty `firecracker/` remains) | `rm -rf /srv/hearth-jail` |
| `/etc/systemd/system/hearth.slice`, and the transient `hearth-jail-anchor.service` | `systemctl stop hearth-jail-anchor.service; rm /etc/systemd/system/hearth.slice; systemctl daemon-reload` |
| account and group `hearth-fs` (1999999) | `userdel hearth-fs; groupdel hearth-fs` (if it remains) |
| `/var/lib/hearth-gate` (downloads, images, logs, scripts, `host.env`) | `rm -rf /var/lib/hearth-gate` |
| In the unprivileged user's home: Rust (`~/.rustup` 818 MB, `~/.cargo`), `~/rustup-dl`, `~/src/hearth`, `~/hearth-build.log` | `rm -rf` those paths |

The plan was to delete the whole cloud project and its signing CA after the
run. That leaves nothing on any host.

## Not done

- **NixOS.** The host was Debian; NixOS (C02 proper) was not tried.
- **Smoke checks after the first stop:** stop/start, resize, clone isolation,
  crash detection and delete. The smoke ends at the first failure.
- **Any source change.** The findings above are reported, not fixed.

## Addendum: runs after the fixes, same VM, same day

Everything above describes the run at `30f993f2`, and is left as it was.

Later the same evening, the fixes for findings 1–5 were built and run on the
same GCE VM: `systemd-detect-virt` `google`, Debian 13, and the same host
logs 01 and 14.

- PermutationResearch/hearth#28 fixes findings 3 and 4.
- PermutationResearch/hearth#29 fixes findings 1, 2 and 5.

The VM was then deleted. The logs below were copied from it first, except
for smoke 6, which survives only as a summary.

| Log | What it shows |
|---|---|
| [17](logs/17-smoke4-after-stop-fix.log) | The slice-1 smoke with #28's first build: **SMOKE PASSED**, 29 of 29 checks |
| [18](logs/18-smoke5-stop-fix-final.log) | The same with #28's final build (binary hashes at the top): **SMOKE PASSED**, 29 of 29, 23:36:02–23:36:57Z |
| [19](logs/19-diag-ctrl-alt-del.log) | Firecracker's `SendCtrlAltDel` ended the VMM 455–617 ms after the request, in 3 of 3 rounds (finding 3's fix) |
| [20](logs/20-checks-stop-fix.log), [21](logs/21-red-proofs-stop-fix.log) | #28 on that VM: fmt, clippy, `cargo test -p hearth-host` 259/0/0, and its red proofs caught. Log 21 includes the x86-only replay of `native()` |
| [22](logs/22-checks-provisioning.log) | #29 on that VM: `cargo test -p hearth-host` 260/0/0, and three red proofs caught. Its `fmt exit=1` was a test-file layout issue, fixed before the commit |
| [23](logs/23-provisioning-verify.log) | #29's provisioning, as the runbook gives it. The preflight passes. It fails with no account at the ID base, and with no anchor unit installed and the slice restarted (`subtree_control` empty, both controllers FAIL). Stopping an *installed* anchor does not disable the controllers. `hearth-host` refuses a UID with no account and leaves no helper intent |
| [24](logs/24-smoke6-documented-provisioning-summary.log) | Smoke 6, with only the documented provisioning: **SMOKE PASSED**, 29 PASS lines. Summary only |

**What the certificate checks prove.** In logs 11, 17 and 18:

- `cert for another principal is refused` tests a certificate for a
  **different machine** (`other.alice`), not a different person.
- `source's cert does not open the clone` refuses `alpha.alice` on `beta`.
- A different person's certificate on someone else's machine is not tested.

**Still not run here:** the two C02 steps on the merged code; the anchor unit
after a reboot; physical hardware; NixOS.
