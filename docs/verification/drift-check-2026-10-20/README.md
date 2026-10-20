# Verify runs only on the tree the turn wrote (2026-10-20)

**The rule.** "Apply the edit, confirm the hash, run the tests, commit the
proof to the journal. If the hash doesn't match, the iteration fails closed
instead of continuing on a drifted tree." This builds on
[edit-hashes](../edit-hashes-2026-10-20/README.md).

## What changed (`threads/calls.rs`, `verify`)

Before a thread's verify command runs:

- **Collect.** Hearth collects the files this turn wrote: each path's last
  `tool.result` `changes` entry since the person's message.
- **Hash.** One read-only command on the machine hashes them all.
- **Match:** a `verify.tree` event (`files: [{path, sha256}]`) is journaled,
  and then the command runs. That event is the proof of the bytes the check
  ran on.
- **Mismatch, or a file missing:** a `verify.drifted` event
  (`files: [{path, expected, actual}]`) is journaled. The command does not
  run, and the turn ends as failed: "the files this turn wrote changed
  before the check (…); nothing was verified".
- **Hashing failed:** the same, with `"unconfirmed": true`. When the check
  cannot be confirmed, it fails closed.
- **Turns with nothing written** are checked as before.

The same `Verified::Drifted` ending applies in the built-in, synthetic and
native runners. Native and synthetic turns record no file changes today, so
they never drift.

## Results (aarch64 `fcnest`, real sshd)

`tests/edit_records.rs`:

| Test | Shows |
|---|---|
| `a_check_runs_on_the_tree_the_turn_wrote_and_says_so` | the check ran. `verify.tree` holds `plan.md` with its after-hash, before `verify.passed`. The turn completed. |
| `a_check_never_runs_on_a_drifted_tree` | the file was changed on the machine while the model was still answering. The check's marker file was never created. `verify.drifted` names the expected and actual hashes. The turn failed with the drift; no `verify.passed`, no `turn.completed`. |
| `an_edit_is_journaled_with_the_file_before_and_after` | unchanged, still passes |

The thread suites that touch verification also pass: `threads` 5,
`thread_tools` 27, `truncated_replies` 18, `provider_stops` 3. Clippy
(`-D warnings`) and fmt are clean.

### Red proofs (`mutants.py`, results in `mutants.json`)

| Mutant | Red at |
|---|---|
| the check is always skipped | "the check must not run on a drifted tree" |
| a mismatch is treated as a match | "the check must not run on a drifted tree" |
| the proof is not journaled | "the tree is journaled" |

## Not covered

- **Files changed by `bash`.** They carried no hashes, so they were not
  checked. Closed later the same day: a bash call now records the files it
  wrote under the working directory, and the check covers them
  ([command-writes](../command-writes-2026-10-20/README.md)).
- **Changes by the check itself.** A verify command that rewrites files
  (a formatter, say) is not detected: the tree is checked before the
  command, not after.
- **No replay.** The hashes record the tree; nothing re-applies an edit
  from them.
