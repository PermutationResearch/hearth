# A replay rule per tool (2026-10-21)

**Asked:** a call cut short by a control plane restart should run again
when its tool only reads. Any other call stays "uncertain, never run
again". The idea comes from Vercel's `durable-harness`, which marks each
tool `safe` or `never`.

**The conditions** (from the owner's notes):

- the classification is explicit and audited, not a heuristic;
- the guest's own history stays non-authoritative;
- re-runs can be counted.

## The rule

**Each tool declares one of two classes** (`tools::Replay`):

- **`Safe`:** it only reads, or waits. A second run changes nothing a
  first would not have.
- **`Never`:** it may have changed something.

The field is required on every `Spec`, so a new tool cannot leave it out.

| Safe (9) | Never (15) |
|---|---|
| `read_file`, `lsp_find`, `zoom`, `date`, `task_ready`, `task_show`, `agent_result`, `list_agents`, `teammate_result` | `bash`, `write_file`, `edit_file`, `lsp_rename`, `debug`, `papercut`, `todo`, `task_add`, `task_claim`, `task_close`, `spawn_agent`, `steer_agent`, `stop_agent`, `ask_teammate`, `html_render` |

**Why `changes` could not decide it.** The approval rule's `changes` flag
says `false` for `papercut`, `todo` and `html_render`, yet all three write
a record. The class is declared on its own.

**`lsp_find` and build scripts.** It can start a language server that runs
the project's build scripts. Running the call again runs them again,
exactly as the model calling `lsp_find` a second time would. That needs no
approval in any mode.

**A guard.** A tool that changes something, or that leaves the machine, is
`Never` whatever it declares (`Spec::replay_on_restart`). A safe tool can
therefore never need approval.

**`read_file` refuses what is not a regular file.** Reading a pipe takes
its data from whoever reads it next, and a device may never end. Before
this change, `wc -c < pipe` waited for a writer.

## Recovery

When a restarted or taking-over control plane finds a call still
`running`, `tools::interrupted` decides from three things:

- the class the call's first `tool.started` recorded (new: every
  `tool.started` records `replay`);
- the tool's class in this control plane;
- how many `tool.replayed` events the call already has.

| Situation | What happens |
|---|---|
| Safe when started, safe now, replayed fewer than `MAX_REPLAYS` (2) times | **Run again.** `tool.replayed {attempt, after: "control plane restart"}`, then `tool.started` (with `attempt`), then the normal run and result. A `replayed` papercut is recorded. |
| Safe both times, already replayed twice | **Given up.** The result is `failed` with "It only reads, so nothing needs reconciling". A `replay_limit` papercut is recorded, and the turn goes on. |
| `Never` then or now, the tool is gone, or no class was recorded (a call started before this change) | **Unchanged:** uncertain, never run again, and the turn stops for reconciliation. |

**Auditing and counting.**

- The journal holds the class at each start, and every re-run.
- Papercuts count re-runs (`replayed`) and give-ups (`replay_limit`).
- The console and AHP projections already accept a second `tool.started`
  for the same call: the console marks the call running, and AHP dedupes.

**Untouched:**

- A dropped SSH connection during `read_file` or `lsp_find` already ended
  as a plain error the model can retry. Only writes and `lsp_rename` report
  "uncertain".
- Native harness tools.
- The verify step: an interrupted verify is still never re-run.

## Tests

- **`tests/tool_replay.rs`** (6, no database):
  - the reviewed classification;
  - no built-in tool declares `Safe` while changing something;
  - the guard;
  - the decision table, including a call with no recorded class and a
    tool that no longer exists.
- **`tests/thread_tools.rs`** (2 new; 29 in the file):
  - **How the crash is staged.** The test machine's sshd gets a
    `ForceCommand` wrapper (`add_config`). It holds any command that names
    the test file until the test removes a flag file, and logs each such
    command. The control plane is then crashed with the read in flight,
    and a second one takes over, as in the existing `bash` restart tests.
  - `a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on`: two
    reads reach the machine; the call is `done`; the model answers from
    the second read's text; one `tool.replayed` (attempt 1); both starts
    record `safe`; a `replayed` papercut.
  - `a_read_cut_short_every_time_is_given_up_without_reconciliation`: three
    crashes. The read reaches the machine three times (once plus two
    replays), and not a fourth: a re-run would wait on the hold for ever,
    which the 60 s bound turns into a failure. The call is `failed`, the
    turn completes, `reconciliation_required` is false, and a
    `replay_limit` papercut is recorded.
  - The existing `a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again`
    (`bash`) still passes: its command ran once.
- **`tests/p0_ssh_limits.rs`:** `read_file_refuses_a_pipe_instead_of_taking_its_data`.

**Green, aarch64 `fcnest`.** Run before and after the mutants:
`tool_replay` 6/6, `p0_ssh_limits` 6/6, `thread_tools` 29/29.

### Red proofs: 10/10 caught by the expected test

Files: `mutants.py`, `run_mutants.py`, `mutants.json`, and excerpts in
`mutant-logs/`.

| Mutant | Caught by |
|---|---|
| `never-run-again`: a safe call is uncertain, as before | `a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on` |
| `run-anything-again`: classes ignored | `a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again` (`bash` ran twice) |
| `no-replay-limit` | `a_read_cut_short_every_time_is_given_up_without_reconciliation` (a fourth run waited on the hold; failed at the 60 s bound) |
| `replays-not-counted`: the count reads another kind | the same |
| `class-not-recorded`: `tool.started` without `replay` | `a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on` |
| `unrecorded-counts-as-safe` | `a_call_started_before_classes_were_recorded_never_runs_again` |
| `declared-class-wins`: the guard removed | `a_tool_that_changes_something_never_runs_again_whatever_it_declares` |
| `bash-declared-safe` | `no_built_in_tool_declares_safe_while_it_changes_something` |
| `lsp-find-not-safe` | `only_the_reviewed_reading_tools_run_again_after_a_restart` |
| `pipes-read`: the regular-file check removed | `read_file_refuses_a_pipe_instead_of_taking_its_data` (timed out after 20 s) |

**What the red proofs left behind.**

- **The new runner adds a time limit per mutant,** which kills the test's
  process group. No mutant needed it: each one failed on its own.
- **`pipes-read` left three shells waiting on the test's pipe.** They were
  killed by PID after the run. No `sleep 3005` or hold shells remained.
- **Every mutated file was put back and given a fresh time.**

## An intermittent failure, not explained

**What happened.** In one full role-suite run (`hearth_app`, 2026-10-21),
the existing `a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again`
failed once. After recovery, the `bash` call was still `running`, not
`uncertain`, though its command had run only once.

**It did not recur:**

- in any other run that day (five runs of `thread_tools` before and after
  the mutants, and two role suites);
- in 8 runs of that test alone, as `hearth_app`;
- in 5 runs of the whole `thread_tools` binary (145 tests).

**The cause is not established.**

- **One guess:** the test's 1.5-second lease running out under load, so the
  recovered run stops before it records the result.
- **It is in the code this change touched.** The `running` branch of
  `resolve_calls` now reads the journal before deciding.
- **What would show it.** The test checks the call's state before the
  turn's last event, so its failure never showed the run's error. Asserting
  `turn.failed` and its error first would.

## Not covered

- **A call started by an older control plane (no recorded class).** This
  is tested only through the pure decision function. The journal is
  append-only, so a test cannot rewrite one into the old format.
- **Whether a re-run changes the outcome.** The interrupted run's result is
  never known, so there is nothing to compare it with. The papercuts count
  how often re-runs happen.
- **Re-runs on real hardware** (`fcnest` only).
