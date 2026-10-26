# Read-only commands run with only the system's programs (2026-10-23)

**Asked:** keep read-only `bash` in `ask` mode, but close the `PATH` gap.
A command the check accepts must run with a fixed system `PATH` and a
scrubbed environment, so a program from the project cannot stand in for
`ls` or `cat`.

**Why:** [read-only commands](../read-only-commands-2026-10-22/README.md)
named the gap under "What this does not do". An agent call runs in the
person's login shell with that session's `PATH`
(`sshca::AGENT_FORCE_COMMAND`). `read_only::command` proves what a command's
words say, not which file runs under a name.

An omp review in the shared checkout had answered the gap by holding every
`bash` call and removing `read_only.rs`. That revert is uncommitted in
`~/hearth` and is not part of this change. The owner chose to keep the
check and pin the path instead.

## What was built

- **`sshexec::pinned_group_script`** is `marked_group_script` with
  `/usr/bin/env -i` before `setsid`. It passes:
  - `PATH=/run/current-system/sw/bin:/usr/bin:/bin` (`PINNED_PATH`);
  - `HOME`, `USER`, `LOGNAME` and `TMPDIR` from the session;
  - `LANG=C.UTF-8` and `TERM=dumb`.

  Nothing else is passed. `setsid`, `sh` and every program in the command
  are looked up on that `PATH`. `TMPDIR` keeps the write-record marker
  where the later listing looks for it.
- **`tools::reads_unasked(spec, mode, arguments)`** is true for a `bash`
  call in `ask` that runs without approval only because
  `read_only::command` accepted it. `tools::run_pinned_bash` runs such a
  call with the pinned script.
- **`threads/calls.rs`** decides this at the approval check, in the same
  transaction, and passes it to `run_admitted`.
  - An approved call is never pinned: a person saw it, so it runs as the
    session does.
  - A replayed call is never pinned. Replays are only for tools that read,
    and `bash` is never replayed.

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh`, at one
compile job, against PostgreSQL 16.15. Builds ran under a guard that stops
cargo if the Mac's root falls under 2 GiB. It fired once, during the
whole-suite run after the red proofs.

**`a_read_that_runs_unasked_finds_only_the_systems_programs`**
(`tests/thread_tools.rs`):
- **Setup.** A `ForceCommand` wrapper on the test sshd prepends a project
  directory holding a `cat` that prints `stood-in`, and sets a variable of
  its own (`HEARTH_PROJECT_VAR`).
- **In `ask`, a read runs pinned.** `cat /proc/self/environ | tr
  '[:cntrl:]' ' '` runs without approval. Its output is the real
  environment, not `stood-in`. It holds the pinned `PATH`, and the
  session's variable is absent.
- **An approved command runs as the session does.**
  `cat /proc/self/environ > env.txt` waits, is approved, and writes
  `stood-in`.

| Run | Result |
|---|---|
| `thread_tools` | 33 passed |
| `read_only_commands`, `command_writes` | 11 and 5 passed |
| The whole `hearth-control` suite | not run: the disk guard stopped it when the Mac's root fell to 1.97 GiB (swap had grown to 14 GiB) |
| `cargo clippy -p hearth-control --all-targets -- -D warnings` | not run, for the same reason |

## Red proofs

Each mutant was applied in the VM copy, the test run, and the file put back
(`run_mutants.py`, `mutants.py`; logs in `mutant-logs/`, results in
`mutants.json`).

All four were red at the test on the first run, each at one of the test's
own assertions.

| Mutant | What it breaks | Caught |
|---|---|---|
| `reads-run-unpinned` | an unasked read runs with the session's `PATH` | the read printed `stood-in`, so the scripted model refused its next reply and the thread went idle instead of waiting |
| `approved-runs-pinned` | every `bash` call runs pinned, approved ones too | `env.txt` held the real environment, not `stood-in` |
| `environment-kept` | `env` without `-i`: the session's variables pass through | `HEARTH_PROJECT_VAR` was in the read's output |
| `session-path-kept` | the pinned script passes the session's `PATH` | as `reads-run-unpinned`: `stood-in`, and the thread went idle |

## Found on the way

- **A NUL byte in a `bash` result ends the turn.** The test's first version
  ran `cat /proc/self/environ`. Its output holds NULs, so recording the tool
  result failed with "database: db error", and the turn ended with
  `turn.failed`.
  - Any command that prints a NUL, such as `cat` of a binary file, does the
    same.
  - This predates this change and is not fixed here.
- **The pinned `PATH` finds only the system's programs.** A tool a person
  installed with `nix profile` (`~/.nix-profile/bin`) is not on it. A
  read-only command naming such a tool fails with "not found" instead of
  running unasked. It can still run with approval.

## Not covered

- **The login shell's own startup files still run before the pinned
  command.** That is `~/.bashrc`, where bash is built to read it under sshd
  (Debian's is), and `BASH_ENV`.
  This is true of every agent call, `read_file`'s included, not only pinned
  ones. Closing it means changing `AGENT_FORCE_COMMAND`, which is outside
  this change.
- **The live guest layout is not tested.** `/run/current-system/sw/bin` is
  the NixOS guest's system profile. fcnest has no `/run/current-system`, so
  the tests found `cat`, `tr` and `setsid` in `/usr/bin`. A booted NixOS
  guest has not run a pinned command.
