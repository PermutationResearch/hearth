# Hearth shared ra-jit cache probe — 2026-10-27

The existing per-user store is shared by default. Read-only status in the primary
Hearth checkout and `/Users/cno/hearth-wt/readonly-bash` selected the same
`/Users/cno/.cache/ra-jit/store` and reported daemon PID 56860. Status reports
the calling shell's selected store, not proof of the daemon's startup variables;
those variables were not visible in the process inspection. The daemon's
Hearth-control worker reported that it did not answer. It belonged to another
session and was not stopped or modified.

## Isolated disk-store reuse

The disposable test repository in `/private/tmp/hearth-rajit-share2` used two Git
worktrees with byte-identical copies of Hearth `crates/hearth-optchat/src/lib.rs`
and `prompts.rs`, a tiny fixture binary, and separate Cargo target directories.
The two builds ran sequentially under the existing machine build queue. Each had
a fresh separate daemon and both pointed to the same initially empty isolated
`RA_JIT_CACHE`; each daemon was stopped before moving on. Rust 1.99.0 and
ra-jit `0.1.0-5faf3179-48a86a8-18e1af503dfec190` were used.

The first daemon reported `frozen, of 26 crates: def maps of 0, impls of 0,
lang items of 0 from the store, 78 written`. The second reported `def maps of
26, impls of 26, lang items of 26 from the store, 0 written`. Each worktree's
fixture binary was then edited identically and the warm invocation reported
`[ra-jit]`, printed `user|11`, and logged a one-function splice. The records
establish cross-worktree analysis-cache reuse; they do not establish compiled
function-cache hits or a measured speedup.

- [First worker](workers-1.log), [second worker](workers-2.log)
- [First edited run](run-1.log), [second edited run](run-2.log)
- [First cold build](build-1.log), [second cold build](build-2.log)
- [First daemon status](status-1.log), [second daemon status](status-2.log)
- Native `ra-jit cache verify`: format 3, 16 packs, 78 records, 7,062,497 bytes,
  one open pack, zero torn bytes, zero corrupt packs.

The initial probe incorrectly expected a `functions found` line and exited 1;
the actual logs exposed `frozen` analysis-cache counters instead. A separate
assertion checked those counters, the changed-source splice, both `[ra-jit]`
lines, and both outputs; all passed. The first no-edit attempt also exited 1
because it had no counters of the expected kind. Neither is a compiled-function
reuse result. No Hearth application suite, VM build, shared-cache GC, global
settings change, or remote cache operation was performed.

Documentation check: `scripts/check-before-commit.sh` was run with the two
changed Markdown files explicitly. Passed: merge conflict, case conflict,
large files, and gitleaks (staged diff; no task files were staged). Skipped:
YAML, TOML, JSON, ShellCheck, rustfmt, guarded-table columns, migration numbers,
and eval verdict (no applicable files). `git diff --check` also passed.
