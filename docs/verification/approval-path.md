# The approval path: proved, tested, trusted

What stands behind the claim that a built-in tool call runs only once a person or
a standing policy let it, and how to check each part again. Written 2026-11-19 for
`feat/approval-path-proofs`, cut from `feat/integration-candidate` at `0223ae03`.

## Scope

The path covered is a built-in tool call: a row in `thread_tool_calls`, decided by
`tools::decide`, run by `Threads::execute`. Hearth has other approvals, each with its
own records, and nothing here says anything about them:

- provider-native sessions (`threads/sessions/permissions.rs`)
- the purchase broker (`commerce/`)
- guest egress and its allow requests (`crates/hearth-egress`, `service/egress.rs`)
- fleet landing reviews, heartbox import and undo, upstream sync
- commands a person configures and Hearth runs unattended: a thread's verify command
  and a loop's exit command reach the machine with no call row and no permit

`auto` mode stays (owner's decision, 2026-11-19). A call it lets through is not
approved by a person: it starts on the standing policy `auto`, and the journal says so.

## What the code does now

- `crates/hearth-approval` is the path, with no I/O and no dependencies. A row's state
  becomes a typed call (`Open::recorded`). Each method decides one `Step`. A step gives
  what follows only when its write changed the row (`Step::written`). The steps that
  start a call give a `Permit`.
- The control plane writes a call's state in one place, `calls::record`
  (`threads/calls.rs`), as a compare-and-set on the state the step started from.
- The functions that run a tool take the permit: `run_admitted`, `run_local`,
  `try_in_clone`, `expose_port`, `publish_port`, `run_fleet_machine_tool`, and
  `tools::run_machine_tool`, `run_machine_tool_with`, `run_pinned_bash` and
  `run_detached_bash`. A permit cannot be copied or built outside the crate.
- `tool.started` records who let the call run, as `admitted_by`: `person`, or the
  policy (`auto`, `allow_rule`, `no_change`, `task_graph`).

The steps and the events are the ones Hearth had. The reservation is the `proposed`
row a model reply creates; nothing new is stored.

## Proved

Kani proves these of `crates/hearth-approval`, for every input within the bound.

| Property | Harness | Bound |
| --- | --- | --- |
| A permit exists only after the row records the start, on a person's approval that landed or a standing policy's grant, for the call it was given for | `no_sequence_of_operations_breaks_the_path` | any 6 operations on one call, each write landing or not |
| A call that may change something gets at most one permit; a call that only reads gets one plus at most `MAX_REPLAYS` | same | same |
| A denied, cancelled or otherwise settled call never gets a permit; a write that did not land yields nothing | same | same |
| Every step goes forward and none leaves a settled state | `every_step_moves_forward` | all 81 pairs of states |
| A settled call is not open: the path offers it no step | `a_settled_call_is_never_open` | all 9 states |
| A call runs again only if it read then, reads now and has replays left | `only_a_call_that_reads_runs_again` | both recorded classes, every class now, every 64-bit count. Reading a class from the journal's spelling is tested, not proved |

Why six operations are enough is an argument, not part of the proof: a call's longest
path is six operations that change something (held, approved, started, two replays,
settled), and `every_step_moves_forward` is why no path is longer. Every state is
reached within five, so the sixth can be any operation from the deepest one, a write
that does not land included. A shorter path is one of the sequences too, filled out
with operations the path does not offer from where the call stands.

The proof is of a model of one row driven through the real functions
(`src/model.rs`). It is not a proof of the control plane: Kani does not read SQL or
async code.

## Tested

| What | Where | Needs |
| --- | --- | --- |
| The same promises, on random sequences of up to 40 operations | `cargo test -p hearth-approval` | nothing |
| The typed path allows exactly the steps the row's trigger does, read from the migration that defines it | `tests/approval_path.rs`, `the_typed_path_allows_exactly_the_steps_the_rows_trigger_does` | nothing |
| Only a person's own command takes a permit with no call behind it | same file, `only_a_persons_own_command_takes_a_permit_without_a_call` | nothing |
| `decide`: an outside call never runs on a policy; a grant names a policy that applies; deny and ask rules only restrict; a whole-tool deny refuses every call | same file, four property tests | nothing |
| A recorded journal replays to the same decisions, each re-derived from its recorded inputs; four altered journals do not replay | same file, `a_recorded_journal_replays_to_the_same_decisions` and the test after it | nothing |
| What a real control plane journals for those calls is that recording | same file, `a_real_runs_journal_is_the_recorded_one` | Postgres and the test sshd (Linux) |
| A turn's end journals `tool.cancelled` for each call it cancels, before its own end event, and that journal replays; a cancel of a call already running does not replay | same file, `a_cancelled_turn_journals_each_call_it_never_started` and `a_journal_that_cancels_a_running_call_does_not_replay` | Postgres and the test sshd (Linux) for the first |
| The egress allowlist admits exactly what one of its entries covers, and an entry more refuses nothing | `crates/hearth-egress/src/allowlist.rs`, two property tests | nothing |
| A budget hold covers every usage the model's window can carry; it is refused, not guessed, without a plain price and window; a request's output limit never shrinks it | `src/gateway_proxy/pricing.rs`, three property tests | nothing |
| Five planted defects in the typed path are each caught by Kani | `tests/mutations/approval-path-*` | Kani |

The existing suites that drive calls end to end were run again on this branch; the
run is recorded below.

## Trusted

Neither proved nor tested here:

- **The row is what the path is told it is.** `record` reads nothing: the state it
  steps from comes from a query under the thread's lock, and the compare-and-set and
  the trigger refuse a write from any other state. Postgres, the lock and the trigger
  are trusted.
- **Two writes do not go through the typed path.** `Threads::finish` cancels calls that
  have not started and marks running ones uncertain, in bulk. The trigger allows both;
  the model includes them as `TurnEnds`. Each call they touch is journaled, before the
  turn's end event: `tool.cancelled` for one cancelled, a `tool.result` with state
  `uncertain` for one that was running.
- **`decide` goes by what a tool declares.** A tool declared as changing nothing, or a
  command `read_only::command` takes as reading, runs on `no_change`.
- **Holding a permit is not checked at run time.** It is a parameter. That nothing
  else builds one rests on Rust's privacy and on the test above for `persons_own`.
- **The TLA+ model** (`docs/formal/ApprovalFlow.tla`) describes the same path and is
  checked by TLC. Nothing compares it with this crate directly. Journals the control
  plane writes are checked against it (`scripts/gate-approval-conform.sh`), which
  covers the paths those journals take and no others.
- **The model gateway** whose budget hold is tested is built only in tests; nothing
  mounts it in the running control plane.

## Not there

- **No expiry.** A call that waits for a person waits until someone decides or the turn
  ends. There is no `expired` state, so nothing is proved about one.

## Run it again

```sh
bash scripts/gate-approval-path.sh           # the proofs, the crate's tests, the five red proofs
bash scripts/gate-approval-path.sh --quick   # the proofs
```

Kani once: `cargo install --locked kani-verifier && cargo kani setup`. The crate has no
dependencies, so the gate needs no VM.

```sh
scripts/lima-dev.sh cargo test -p hearth-control --test it_access approval_path::
scripts/lima-dev.sh cargo test -p hearth-control --lib gateway_proxy::pricing
scripts/lima-dev.sh cargo test -p hearth-egress --lib allowlist
```

## Runs

All on 2026-11-20 at `34b08a62` unless a row says otherwise.

**Kani 0.68.0 (CBMC 6.11.0), macOS on Apple Silicon.** `scripts/gate-approval-path.sh`
exited 0 in 1,105 s: 4 harnesses verified, `cargo test -p hearth-approval` passed, and
all 5 red proofs were caught (Kani failed each harness with the defect applied). Run
alone, `no_sequence_of_operations_breaks_the_path` took 65 s: 505 checks, 0 failed,
1 unreachable. Kani's own cold compile is most of each run's time.

**Lint.** `cargo clippy -p hearth-control -p hearth-approval -p hearth-egress
--all-targets --keep-going -- -D warnings` on macOS: clean.

**Tests in fcnest** (Linux aarch64, rustc 1.99.1, `-j1`, Postgres and the test sshd):

| Target | Result |
| --- | --- |
| `hearth-approval` | 6 passed |
| `hearth-control --lib` (includes the 3 pricing properties) | 146 passed |
| `approval_path` | 9 passed |
| `approval_rules` | 20 passed |
| `tool_replay` | 7 passed |
| `eval_configuration`, `properties`, `thread_properties` | 1, 3, 2 passed |
| `ahp`, `integration_tools`, `thread_code_tools` | 9, 9, 3 passed |
| `real_code_tools` | 9 ignored: they need rust-analyzer, cargo, cc and gdb 14+ in the machine. Built, not run |
| `otel_traces`, `subagents`, `tasks`, `teammates` | 7, 9, 7, 14 passed |
| `threads` | 27 passed |
| `hearth-egress --lib` | 67 passed, 17 ignored (not examined) |

**Tests in fcnest on the tree of 2026-11-19 23:40**, before `830e9689`: `thread_tools`
43, `detached_calls` 7, `questions` 7, `decisions_need_browser` 20, `person_commands` 6,
`try_in_clone` 7, `previews` 8, `hosting` 12, `fleet_tools` 8, `machine_command` 9,
`command_writes` 5, `file_edits` 2, `hashline_edits` 7, `p0_ssh_limits` 6, `debug_tool`
11, `lsp_tools` 6, `desktop_tools` 8: all passed. Since then, the code these exercise
changed only in `hearth-approval`, where `interrupted` now delegates to
`interrupted_as` with the same logic. They were not run again at `34b08a62`.

**The other 157 `hearth-control` test files, natively on macOS** at `8639cbbe` (same
code as `34b08a62`, plus red proofs), against a private PostgreSQL 16:

- 134 files passed. 19 of those ran no tests: 12 need `--features synthetic-provider`
  (below), `upstream_driver` is Linux-only, and 6 are ignored without real models or
  hosts.
- 23 files failed, 86 tests in all. The same 23 files were then run on the base,
  `0223ae03`, in a separate worktree. Every test that failed on this branch also
  failed there. `heartbox_review` did worse on the base: 4 failures against this
  branch's 1, so 3 of its tests are flaky. None of the 86 is in code this branch
  changed; they fail where macOS differs from the Linux these tests target (git, shell
  and terminal setup, fleet scripts).
- With `--features synthetic-provider`, 12 files: 8 passed, including `provider_runtime`
  except for one test. `gateway_grants` (9), `gateway_proxy` (15) and `native_gateway`
  (2) fail before any Hearth code runs: macOS's `/usr/bin/openssl` (LibreSSL) cannot
  generate the ED25519 keys they need. `provider_runtime`'s
  `uncertain_native_verification_requires_reconciliation_without_completion` fails on
  a `verify.failed` field written in `threads/runtime.rs`, which this branch does not
  change. Rerunning it on the base was stopped by the 4 GB disk guard, so that it fails
  there too is not shown.

**Red proofs for the control-plane tests.** Three more,
`tests/mutations/approval-path-{trigger-and-typed-steps-agree,auto-is-not-a-grant-in-ask,replay-refuses-a-start-without-approval}`,
each break what one test in `tests/approval_path.rs` guards. Their checks run through
the Lima VM, which another session held, so they were replayed natively with the same
test selectors (`REGRESSION_MUTATIONS_DIR` pointing at native copies of the checks).
All 3 were caught. The VM checks themselves have not been replayed.

**The same 35 files and `real_code_tools` on Linux** (fcnest, 2026-11-20, at
`e7647ff4`, the same code as above), with the owner's go-ahead to stop the live VM for
it:

| Files | Result |
| --- | --- |
| The 23 that failed on macOS | 20 passed. 3 tests failed, below |
| The 12 with `--features synthetic-provider` | All passed, `provider_runtime` 10 of 10 and the three gateway files included: their macOS failures were macOS's |
| `real_code_tools` with `--include-ignored` (rust-analyzer, gdb 15, cc in the VM) | 8 of 9 passed |

The four Linux failures, none in code this branch changes:

- `http_auth` `the_api_needs_a_live_session`: 401 where it expects 204.
- `purchase_gateway_e2e`: the test needs `HEARTH_TEST_NODE` (Node 24) and the payments
  adapter's dependencies, which the VM does not have.
- `workspace_reviews` `journal_retry_permissions_and_context_have_no_dispatch_side_effect`:
  sharing a machine with a CLI token is refused (`browser_required`), a rule older than
  this branch.
- `real_code_tools` `a_rust_analyzer_rename_changes_every_file_and_still_builds`:
  rust-analyzer itself answered "No references found at position". The tool ran and
  passed the server's answer back.

**On the base commit on Linux** (fcnest, `0223ae03`, with the owner's go-ahead): the
first three failed the same way, the same single test in each file. The rust-analyzer
rename passed on the base, so it was run twice more on this branch at `e5cf8650`; it
passed both times (17.5 s and 10.0 s). Its one failure was rust-analyzer's own,
intermittent. None of the four is caused by this branch.
