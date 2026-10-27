# ra-jit Hearth-control recovery — 2026-10-27

The old shared daemon PID 56860 reported its Hearth-control worker PID 56861
unresponsive. The worker had already exited with status 1; its final log ended
`Error: No such file or directory (os error 2)` after compilation. Its recorded
executable and link/build paths were under
`/private/tmp/hearth-hybrid-target-01a17afc`, which no longer existed. The log
does not identify the exact missing file, so this is a supported explanation,
not a proven root cause. The machine-wide queue was idle when recovery acquired
its ticket, and the daemon had no ready worker. Its old state and log were saved
before the daemon was stopped: [status](pre-recovery-status.log),
[worker log](worker-before.log). No target directory was deleted by this task.

Before recovery the store reported 96 sealed packs, 1,776,624,220 bytes;
all were used within the preceding hour. Its adaptive budget was about 1 GiB.
The Hearth wrapper now defaults to `RA_JIT_CACHE_MAX=4G`, preserving any explicit
value; fresh zsh sessions receive the same overrideable default from the user's
`~/.zshenv`, and ordinary Cargo compiler children receive it from the user's
`~/.cargo/config.toml` `[env]` with `force = false`. Both user settings affect
the shared user-wide store. They do not retrofit a process started earlier.
An isolated Cargo probe established that Cargo `[env]` reaches rustc wrappers
but not an external `cargo ra-jit` subcommand. Use the Hearth wrapper or export
the variable in a shell that did not load the zsh default.

During the restart and check interval the shared store fell to 86 sealed packs,
1,175,907,362 bytes. The available logs do not identify who removed or evicted
the roughly 600 MB difference. The entries were not backed up or restored; they
are recomputable. Do not claim the original warm set was preserved. A read-only
process environment inspection confirmed the new daemon and check worker both
had `RA_JIT_CACHE_MAX=4G`; the check worker also had the existing shared store
and persistent external target selected. This is not a guarantee against an old
process using a smaller budget.

The first verification `bash scripts/ra-jit.sh check --locked --offline -p
hearth-control --lib` exited 101 with unresolved imports across unrelated
workspace tests; see [check output](check.log). The cited test dependencies
exist in their manifests. This is ra-jit's workspace check result and is not
proof that ordinary rustc fails, nor proof of a responsive build worker. The
new check worker was alive, but its response contained these errors.

The first focused binary build failed before compilation: the globally chained
sccache rejected explicit `CARGO_INCREMENTAL=1`. The retry retained the outer
machine build queue and bypassed sccache only for this probe. The same Hearth
checkout at commit `b13cb78` was used, including its existing working-tree
changes; no Hearth Rust source was changed by this task.

The retry built `hearth-control` successfully with ordinary rustc in 14m 25s on
`/Volumes/LaCie/hearth-rajit-control-target`. ra-jit reported that its attempt at
the Hearth-control build script was unsupported and fell back to rustc for that
script. The restarted daemon then reported a Hearth-control worker **ready**;
the next unchanged build reported `[ra-jit]` in 0.14s and the daemon counted one
served build. [Build log](control-build.log), [ready status](control-status.log).
The binary's `--help` command ran successfully after the warm build:
[output](control-help.log). These single runs are a smoke check, not a benchmark
or evidence of an edited-source build. The unrelated ra-jit workspace check
failure above remains unresolved; no full Hearth suite was run.

After the rebuild, fresh zsh sessions in `/Users/cno/hearth` and
`/Users/cno/hearth-wt/readonly-bash` each reported the same user-wide store:
89 sealed packs, 1,190,900,562 bytes, and a 4,294,967,296-byte limit. The earlier
cross-worktree fixture proved analysis-cache reuse, not compiled-function hits.
This budget covers the observed retained store, but cannot promise every warm
entry will survive future growth or a process using another budget.

Wrapper regression tests failed before the 4 GiB default was added and passed
afterward, including explicit `6G` and `off` overrides. Fresh zsh startup was
checked with unset, `6G`, `off`, and empty values. Hearth's explicit-file hook
run passed merge conflict, case conflict, added large files, ShellCheck, and
gitleaks (staged diff; no task files staged); YAML, TOML, JSON, rustfmt,
guarded-table columns, migration numbers, and eval verdict were skipped because
no applicable files were selected. Shell syntax and `git diff --check` passed.
