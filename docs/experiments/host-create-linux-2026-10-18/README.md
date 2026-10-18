# Real Linux/ZFS smoke: host create fixes

**Passed, 2026-10-18:** all 10 targeted checks on real ZFS/ext4 with the unchanged release binary built from `abfb7f3d1345d0f8cb85ac393654f09a63600225`. Device readiness, failed-create rollback, real busy cleanup retries, name reuse, and ownership protection passed. Test resources were removed, disk trimmed, and **fcnest verified stopped**. Hearth's image/build path is unchanged.

This verifies the [host fixes](../../plans/host-create-fixes.md) against actual Linux device paths, ZFS volumes, mounts and filesystem tools. It is a targeted create/resize smoke, not the full boot/SSH lifecycle suite.

## Environment and scope

- fcnest: aarch64 Ubuntu, Linux 6.8.0-147-generic, ZFS userland/kernel 2.2.2-0ubuntu9.5, 4 vCPUs, 4 GiB assigned RAM, no swap. `vm.overcommit_memory` stayed **0**.
- Built through the existing `bash scripts/build-linux.sh aarch64` on the Mac; copied the resulting static Linux release binary into the disposable directory. Nothing was installed over `/usr/local/bin/hearth-host`. Binary SHA256: `c9fec7c4998a2ebbd9fba8585e9442ac8e5f725f1a021dfb2b9dc9ca75dfbe92`.
- Dedicated pool `hthcreate261018`, backed by a sparse 1 GiB file with lz4 compression and no filesystem mountpoints. Test state and tools lived at `/home/cno.guest/hearth-create-smoke-20261018`.
- Created a minimal 64 MiB ext4 fixture and imported it as a 1 GiB image. This fixture exercises personalization with real SSH key generation, but contains no bootable OS; its kernel file is a placeholder. **No nested VM was booted and no guest image was rebuilt.**
- Normal create and stopped resize ran without command shims. Fault cases used a private per-command PATH; all ZFS, mount/unmount and successful filesystem operations still ran the real host tools. Only the explicitly recorded fsck/key-generation failures were injected. No production test hooks or source changes were added.

## Results

The corrected run executed **21 Hearth commands**: 15 successes and 6 intentional failures with expected exit 1. All 10 higher-level checks passed.

| Check | Evidence |
|---|---|
| Create larger than image | Unshimmed create grows the device and ext4 filesystem to exactly 2,147,483,648 bytes |
| Stopped resize | Unshimmed resize grows both to exactly 3,221,225,472 bytes |
| Delayed device readiness | After real ZFS growth, drain udev events, hide only this test zvol's alias for 2 seconds, then restore it; Hearth's real fsck starts **2.066 s** after hiding and succeeds |
| Negative readiness control | During that absence, directly invoked real `e2fsck -f -n` exits **8** with “No such file”; this is not a second old-binary run |
| Device timeout | Keep the alias hidden; create fails in **10.200 s** with the readiness timeout, without running fsck; dataset, alias, mountpoint and state are removed; same name succeeds afterward |
| Filesystem-check failure | Inject fsck exit 8 after real clone/growth; actual ZFS rollback removes the volume and state; same name succeeds afterward |
| Busy dataset destruction | Hold the real zvol open for 2 seconds, inject fsck failure; real `zfs destroy` returns **1 / dataset is busy** nine times, then succeeds on attempt **10**; name is reusable |
| Busy unmount | A bounded helper holds its cwd on the real mounted filesystem; inject host-key generation failure; real `umount` returns **32 / target is busy** nine times, then succeeds on attempt **10**, followed by zvol destruction and name reuse |
| Failed clone ownership | The shim creates a real competing clone before forwarding Hearth's clone; the second clone fails, and Hearth preserves the preexisting volume while releasing its reserved state |
| Existing state ownership | A preexisting state directory and marker are preserved; no machine volume is created |
| Final state | Machine list has only its table header; real ZFS lists only the source image volume; no created machines remain |

The table separates the negative readiness observation from the delayed-device check; the runner records those together as one of its 10 checks. Helpers signal completion and are checked for exit; cleanup also terminates any remaining helper owned by this run before unmounting.

This confirms the missing-device gate and recoverable busy cleanup behavior on this host. It does not establish the original spike orphan's exact destroy error, which was not captured. It also does not cover every kernel/udev timing, persistent permission failure, actual guest boot, or full workspace/Postgres behavior. Permanent cleanup-failure reporting remains covered by the prior host regression tests.

## Harness failures and rerun

The first VM startup's host agent received SIGINT during preparation, before a pool was created. The prepared smoke was subsequently run with startup, execution, evidence capture, cleanup and shutdown in one driver session; the initial SIGINT's source was not established.

**Attempt 1 exited 1:** its nine substantive checks passed, but the final assertion tried to parse `machine list` as JSON. That CLI emits a human table, with just a header when empty. Its `failure.json`, full outputs, events, cleanup and stopped-VM evidence are preserved in `attempt-1/`. The test driver originally recorded this smoke exit separately; it was corrected to propagate it after cleanup/shutdown.

The final check now requires a header-only table and exactly the source image in real ZFS. **Attempt 2 reran the whole smoke and exited 0.** No production source change was needed between attempts. Both attempts completed cleanup and verified the VM stopped.

## Cleanup and build-path verification

`evidence/cleanup.json` verifies the dedicated pool, backing file, state and owned mounts are absent, and memory policy unchanged. The outer driver then removed the copied binary/scripts/evidence directory from the VM, trimmed **3.5 GiB**, observed **3.6 GiB disk free**, and verified `Stopped` in `vm-final.json`. Previously saved CLI-spike recordings and other VM data were preserved.

`provenance.json` records hashes of the image flake, lockfile, guest module, Cargo manifest/lockfile, linker config and existing build/Lima scripts. All eight hashes matched the live repository after the smoke. No production source, image or build configuration was edited for this smoke. Pre-commit/pre-push hooks are **skipped** because Hearth has none configured. Python syntax, saved-evidence validation and staged whitespace checks **pass** before committing these findings. The full host suite and Clippy were not repeated for this evidence-only follow-up; their earlier results are recorded in the fix findings.

## Reproduction and saved files

`run-smoke.py` is the exact Linux runner, with `shim.py` and `helper.py` implementing the private fault cases. `drive.py` is the exact Mac orchestrator, including evidence preservation, cleanup and shutdown. They intentionally name a disposable directory and pool; use a new directory and refuse existing resources when adapting them. The Linux runner requires root, ZFS, ext4 tools, OpenSSH, Python 3 and udevadm. Build the same committed binary through the existing build script and supply `provenance.json`; the runner verifies its digest before creating the pool. The Mac driver uses local absolute paths saved as provenance, not portable configuration.

`evidence/` contains commands/exits/output, real-tool events, environment, checks, negative-fsck result, summary and cleanup. `run.log`, `smoke-exit.txt`, `trim.txt`, `disk-final.txt` and `vm-final.json` preserve finalization evidence. `attempt-1/` retains the first failure. No binaries, guest private keys or pool images are stored here.

Validate the saved results without restarting the VM:

```sh
python3 docs/experiments/host-create-linux-2026-10-18/validate.py
```
