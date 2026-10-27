# Hearth ra-jit GC verification — 2026-10-27

The change adds `scripts/ra-jit.sh` in the Hearth repository. No HSM changes from
this task remain: its three initially edited files were restored byte-for-byte
to the pre-task snapshots, preserving existing dirty work.

- `bash scripts/ra-jit.test.sh`: passed. Uses external-command fixtures to check
  the real Hearth CLI: collection, dry run, disabled/uninitialized stores,
  incompatible formats, zero budgets, errors, native Cargo routing, automatic
  maintenance and exit-status preservation. [Output](shell-tests.log).
- Regression proof: the initial test failed with the new command absent. An
  isolated copy with `maintain_store` disabled then failed at the post-build
  collection assertion. [Mutation output](mutation.log). Shared files were not
  changed for that mutation.
- Actual installed native GC: ra-jit
  `0.1.0-5faf3179-48a86a8-18e1af503dfec190`, Rust 1.99.0, isolated temporary daemon,
  target and function store. The populated fixture was `hsm-core --lib` (20
  tests), reused from the initial scope inspection; this is a cache/daemon smoke,
  not a Hearth application test. The production Hearth GC command operated on
  that isolated store through `RA_JIT_CACHE`.
- [GC output](gc.log): evicted one old valid 5,703,904-byte pack, kept both warm
  packs (9,117,552 bytes), removed one eligible abandoned temporary, and preserved
  a locked temporary writer. The test executable's hash and mtime were unchanged.
  The dry run preserved all fixture files. [Receipt](gc-proof.json).
- Before and after collection, all 20 tests passed and both completion lines
  reported `[ra-jit]`: [before](warm-before.log), [after](warm-after.log). Build
  times were single samples, 0.20 s and 0.30 s; no speedup claim. The
  [same daemon and worker remained ready](status-after.log), then the isolated
  test daemon was explicitly stopped to release memory.
- [Native store verification](verify.log): two packs, 5,031 records, zero corrupt
  packs, zero torn bytes.

Initial probe limitations and corrections: the sandbox blocked the temporary
socket (`Operation not permitted`), so a passing Cargo fallback was not accepted
as warm-JIT evidence. The warm probes were rerun outside that sandbox. Cold Cargo
compilation emitted a nonfatal rust-objcopy SIGABRT warning because the installed
toolchain could not locate `libLLVM.dylib`; its 20 tests still passed. The first
GC fixture used unrecognized temporary filenames and failed its cleanup
assertion; repeating with native `<pack>.<pid>-<nanos>.tmp` names passed. No
production fix was required for that fixture correction.

No Hearth Rust source changed. The full Hearth Rust suite, VM smoke, deployment,
remote cache, and shared user-cache collection were not run.

Final Hearth checks:

- `bash scripts/ra-jit.test.sh`: passed all nine scenario groups from the
  installed Hearth files. Shell syntax checks and `git diff --check` passed.
- `bash scripts/ra-jit.sh gc --dry-run`: passed against the existing user store;
  no shared cache was collected. This command shell initially lacked
  `~/.local/bin` on PATH, so both ra-jit and pre-commit were unavailable. Retrying
  with the existing installed-tool directory on PATH succeeded; no installation
  or global environment edit was made.
- Hearth `scripts/check-before-commit.sh` with explicit changed filenames:
  **passed** merge-conflict, case-conflict, large-file, JSON, ShellCheck, and
  gitleaks hooks. Gitleaks checked the staged diff; no task files were staged.
  **Skipped** YAML, TOML, rustfmt, guarded-table column, migration-number, and
  eval-verdict hooks because no applicable files changed. No hook was weakened
  or bypassed. No commit or push was requested or performed.
