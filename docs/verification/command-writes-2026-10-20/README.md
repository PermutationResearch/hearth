# Command writes, code tools in a thread, guest MaxStartups (2026-10-20)

Three gaps left open by the [drift check](../drift-check-2026-10-20/README.md),
the [LSP tools](../lsp-tools-2026-10-20/README.md), the
[debug tool](../debug-tool-2026-10-20/README.md) and the
[MaxStartups finding](../test-sshd-maxstartups-2026-10-20.md).

## 1. What a `bash` call wrote is journaled and checked

**Before.** Only `edit_file`, `write_file` and `lsp_rename` recorded file
hashes. A file written by `bash` was never checked before verify. A file the
turn edited and then changed with `bash` failed the drift check, because the
edit's hash was the last one recorded: false drift.

**Now.**

- **Marker.** The bash call creates a marker in `${TMPDIR:-/tmp}`
  (`hearth-bash-<random>`) inside its process group, then waits 20 ms
  before running the command (`sshexec::marked_group_script`). File times
  come from a coarse clock, a few milliseconds per tick. Without the delay,
  a file written at once got the marker's time and was missed: two of the
  new tests failed that way before the delay.
- **Listing.** When the command ends, a second short call
  (`tools::command_changes`, 30 s limit) lists every regular file under the
  working directory that is newer than the marker, hashes it, and removes
  the marker.
  - **In a git repository**, the candidates are what git reports as
    changed or untracked-but-not-ignored, so build output under ignored
    directories is left out.
  - **Outside git**, it uses `find -newer`, skipping `.git`.
  - The list runs even when the command timed out; a cancelled call is not
    listed.
- **Records.** Each file goes into `tool.result` `changes` as
  `{path, before_sha256: null, after_sha256, by_command: true}`. The hash
  before is not known for a command.
- **Bounds.** At most 200 files are recorded per call. When files may be
  missing, `changes_unlisted` says why: more than 200, the listing timed
  out or failed, a path with control characters, or the call was cancelled.
- **Drift check** (`threads/calls.rs`).
  - Records are compared by the file they name (`tree_key`: relative to
    the working directory, `.` and `..` resolved by name). `./plan.md` and
    `plan.md` are one file, and the last record wins.
  - `verify.tree` carries `unlisted` with the reasons from this turn's
    calls. A turn whose only record is a reason still journals
    `verify.tree`, with no files.
  - An incomplete record does not fail the turn. It is journaled, so the
    proof says what it does not cover.
- **What the model sees** is unchanged.

**Not seen.**

- Files outside the working directory.
- Files whose times were set back (`cp -p`, `tar x`, `touch -d`).
- Deletions.
- Writes by processes still running after the call.
- Files changed by `debug` sessions.

Each call costs one more SSH round trip, plus the 20 ms delay before the
command.

## 2. The code tools inside the thread loop

`tests/thread_code_tools.rs` runs the thread runner with the scripted servers
configured through `ToolSetup` (`common::agent::world_tooled`, fixtures kept
outside the working directory):

| Test | Shows |
|---|---|
| `a_thread_renames_through_the_language_server_and_checks_the_renamed_tree` | the model's `lsp_rename` renames 3 files; the journal records each file's hash after the rename; `verify.tree` lists the 3 renamed files before `verify.passed`; the model is told "renamed `greet` to `welcome` in 3 files" |
| `in_ask_mode_a_rename_waits_for_approval` | nothing changes until a person approves; then the rename lands |
| `a_thread_debugs_a_program_and_the_session_ends_with_the_call` | in `ask` mode no adapter starts before approval; afterwards the journaled result and the model's next request carry `stop 1 (breakpoint): prog.txt:3 in main` and `x = 1 (int)`; no adapter is left running |

## 3. Guest sshd `MaxStartups`

Every tool call is its own SSH connection. Several threads, subagents and
terminals on one machine can have more than ten connections authenticating
at once. OpenSSH's default (`10:30:100`) then drops some at random, and the
call fails with no reason.

- **Debian/Ubuntu guests.** hearth-host's `SSHD_DROPIN` (written as
  `sshd_config.d/hearth.conf`) now sets `MaxStartups 64:30:128`: drops start
  at 64 unauthenticated connections and are total at 128.
- **NixOS guests.** `images/nixos/guest.nix` sets the same value. Evaluated
  offline in fcnest: `config.services.openssh.settings.MaxStartups` is
  `64:30:128`. The NixOS image was not built or booted.
- **Test.** `crates/hearth-host/tests/sshd_dropin.rs` passes the drop-in to
  a real OpenSSH `sshd -T` behind an `Include`, as on stock Ubuntu. The
  effective configuration has `maxstartups 64:30:128` and both certificate
  settings.
- **vsock.** The `sshd -i` connections (one process each) are unaffected.
- **Not added:** a retry of an SSH connection dropped before the remote
  group started. It would be safe, since nothing ran, but it was not
  asked for.

## Results (aarch64 `fcnest`, real sshd, real Postgres, scripted models)

- **`tests/command_writes.rs`, 4/4 (tool level):**
  - only the files the command wrote are recorded, with their hashes;
  - in a git repository, a tracked file and a new file are recorded, while
    an ignored `target/` file and a file changed before the call are not;
  - 205 files written → 200 recorded and "more than 200 files";
  - a command cut off by its time limit still records what it wrote.
- **`tests/edit_records.rs`, 5/5:**
  - `a_file_a_command_wrote_is_checked_before_the_verify_command`: a file
    changed after `bash` wrote it stops the check (`verify.drifted` with
    both hashes);
  - `a_command_that_changes_a_file_the_turn_edited_is_not_drift`: an edit
    of `./plan.md` and then `>> plan.md` pass, and `verify.tree` holds the
    final bytes;
  - the earlier 3 tests are unchanged.
- **`tests/thread_code_tools.rs`, 3/3** (table above).
- **`hearth-host` `tests/sshd_dropin.rs`, 1/1**; `cert_and_rpc` 9/9.
- **Whole tree:**
  - `cargo test --workspace --no-fail-fast`: 992 passed, 0 failed, 31
    ignored (162 suites). Every existing bash test passed with the new
    records.
  - `hearth-control` as `hearth_app`: 390 passed, 0 failed, 4 ignored.
  - `cargo clippy --workspace --all-targets -- -D warnings` and
    `cargo fmt --all -- --check`: clean.

### Red proofs (`mutants.py`, results in `mutants.json`)

All 8 went red at their target:

| Mutant | Red at |
|---|---|
| a command's files are not recorded | the edit-then-command turn failed as drift ("the turn's own command is not drift") |
| records are compared by path text, not by file | the same turn failed as drift: `./plan.md` and `plan.md` were two files |
| git's ignore rules are not used | `target/out.bin` was recorded |
| files changed before the call are recorded | `dirty.txt` was recorded |
| no cap | 201 files recorded |
| no delay before the command | nothing recorded: both files had the marker's time |
| `debug` no longer waits for approval | the thread was `idle` instead of `waiting_approval` |
| the guest drop-in loses `MaxStartups` | "sshd's effective configuration has `maxstartups 64:30:128`" |
