# Host disk readiness and failed-create rollback

Implemented 2026-10-18 after the [piece-0 findings](slice-3-piece-0-findings.md#harness-corrections-and-host-findings). Hearth's image/build path is unchanged. Initial verification used local host tests on macOS. The subsequent [real Linux/ZFS smoke](../experiments/host-create-linux-2026-10-18/README.md) passed all 10 targeted checks; test resources were removed and fcnest stopped afterward.

## Cause and change

`grow_disk` set the zvol size and immediately called `e2fsck`. Unlike image import and personalization, it did not wait for `/dev/zvol/<dataset>` to appear. It now uses the existing 10-second device readiness gate before filesystem checking and growth. This covers both `machine create --disk-gib` and stopped-machine resize.

Create already attempted rollback, but ignored destroy errors and attempted to destroy the target even when `zfs clone` itself failed. Create now reserves its state directory exclusively and tracks whether its clone succeeded. Rollback destroys only that successful clone and removes the state directory it reserved. An existing unrecorded directory is refused; a dataset created by another operator during a failed clone is preserved.

Rollback retries errors whose stderr contains `busy`, at 200 ms intervals with at most 10 seconds of sleeps. Permission failures and command-launch errors are not retried. If destruction still fails, the returned error includes the original failure, cleanup error, and dataset path. This does not promise cleanup when the host refuses it. The earlier spike did not capture the failed destroy's stderr, so its exact cause remains unknown; the regression reproduces a transient busy-dataset failure rather than claiming that was the original cause.

Personalization also retries busy unmounts before rollback can destroy the disk. If identity writing and unmounting both fail, both errors are retained. Empty mount directories are removed after a successful unmount or failed mount; a still-mounted guest is never traversed recursively to clean it up. The existing `nosuid,nodev,noexec` mount policy is unchanged.

This fixes the machine-create transaction. The separate image-import and machine-clone rollback transactions were not redesigned; machine clones do benefit from the shared personalization unmount handling.

## Regression evidence

`crates/hearth-host/tests/create_failure.rs` exercises the real public `Host` interface with a stateful `Sys` implementation for external ZFS, device, and mount behavior. It needs no root, ZFS, KVM, or VM.

| Behavior | Tests |
|---|---:|
| Create growth readiness, resize readiness, device-timeout rollback | 3 |
| Recoverable busy destroy and busy unmount, with name reuse | 2 |
| Permanent destroy denial, persistent busy destroy, permanent unmount failure | 3 |
| Failed clone preserves another operator's dataset; existing state directory is refused | 2 |
| Identity and mount failures remove unused mount directories and owned state | 2 |

All **12** regressions were run against the original `host.rs` from baseline commit `5e79561` and failed for the expected behavior, not compilation errors. The exact fixed source was restored in a `finally` block, then the full host suite passed: **39 tests** (8 certificate/RPC, 12 create-failure, 16 lifecycle, 3 network/config). Zero-test unit/doc harnesses are not included in that count.

Checks run after restoring the fix:

```sh
cargo test -p hearth-host --locked --offline
cargo clippy -p hearth-host --all-targets --locked --offline -- -D warnings
rustfmt --check --edition 2024 crates/hearth-host/src/host.rs \
  crates/hearth-host/src/host/cleanup.rs crates/hearth-host/tests/create_failure.rs
```

All passed. An initial offline baseline run failed because the Mac's registry cache lacked the workspace's `ahp` metadata. A normal `cargo test -p hearth-host --locked` resolved it and passed the original 27 host tests; subsequent runs passed offline. No manifest, lockfile, linker, image flake, guest module, or build script was changed.

Pre-commit/pre-push hooks: **skipped**, none configured in Hearth. Staged whitespace checking: **passed** before commit. The subsequent [real Linux/ZFS smoke](../experiments/host-create-linux-2026-10-18/README.md) verified create/resize growth, delayed-device readiness, timeout rollback, actual busy destroy/unmount retries, name reuse and ownership protection. Its first attempt failed on a final harness assertion; the corrected complete rerun passed. Full workspace/Postgres suites, deployment, guest boot and image builds were **not run** for these fixes. The existing build path is unchanged; the isolated test resources are removed and fcnest is stopped.
