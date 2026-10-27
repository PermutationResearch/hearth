# Heartbox workspace proof — 2026-10-25

Source: isolated Heartbox candidate at base `7d873b6e5db877da17894a2e695260def64f9118`, including working-tree Heartbox changes. Exact tested `worker_scripts.rs` SHA256: `8ee1c11f8f963567cc23e0914c3e15368196ac34293f2052e1788c3749c6362a`.

Eight direct exact-source shell/Git behavior checks passed on the already-running `lima-hearth` Linux aarch64 VM, only within `/tmp/heartbox-workspace-01a1722f`. No build, shared source sync, sudo command, service change, cloud request or model call was used. These are script behavior checks, not executed Rust tests or guest-isolation qualification.

- A complete bundle initializes an absent workspace when base equals seed; no canonical credential helper is imported.
- A committed result containing binary bytes is captured with matching size/hash; the retained bundle survives worker-directory deletion.
- A full advanced-base bundle includes the seed ancestry and exact requested base.
- An incremental bundle is rejected by the empty native repository.
- Nonempty personal files are preserved and initialization refused.
- A symlinked workspace with an empty target is refused without writing through it.
- Both assume-unchanged and skip-worktree flags fail to conceal dirty tracked bytes during collection.

The checksum regression uses the same assertion across green/red/green runs: corrupted transport bytes must fail before the worker directory is created. Original source exits 32 with no directory; removing the expected-bundle-hash guard creates the directory before later Git pack validation fails, making the assertion fail; restoring the guard exits 32 before creating the directory again. See `passed-run/result.json`, the exact source snapshot, driver and mutation patch.

The first attempt failed: Git fsck cannot enumerate the existing safe private view's symlinked refs directory. The implementation was corrected to validate all objects reachable from the explicit BASE commit using `rev-list --objects --missing=error`, retaining the configuration-free private view. First-attempt stderr is preserved, and the complete check set ran after that correction.

Nine Rust public-seam regression tests were added in `crates/hearth-control/tests/fleet_worker.rs`; they have not yet been compiled/executed. The parent integration run owns those checks. Check-only rustfmt passed on the owned source and test files.
