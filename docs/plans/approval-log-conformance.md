# Approval path: check real journals against the model

**Status:** step 0 built 2026-11-21 (see [Step 0 as built](#step-0-as-built)); step 1,
the event map, written 2026-11-21 as
[approval-flow-events.md](../formal/approval-flow-events.md); steps 2 to 5 not
started. Written from `feat/integration-candidate` at `bbd955ce` (PR #19
merged).

Related: [the formal model](../formal/README.md),
[the approval path: proved, tested, trusted](../verification/approval-path.md),
[approval-flow decisions](../decisions/approval-flow-spec.md).

## The gap

The approval path for built-in tool calls has three descriptions, each checked
by itself:

| Description | Checked by | Compared with |
| --- | --- | --- |
| `docs/formal/ApprovalFlow.tla` | TLC, `scripts/gate-approval-flow.sh` | nothing |
| `crates/hearth-approval` (typed path, permits) | Kani + proptest, `scripts/gate-approval-path.sh` | the row trigger (migration 0074), recorded journals |
| The running control plane | the end-to-end suites | its own recorded journal (`a_real_runs_journal_is_the_recorded_one`) |

The docs already say what is missing. `docs/formal/README.md`: "Each action names
the code it stands for, and nothing checks that they still agree." And
`docs/verification/approval-path.md`, under Trusted: "Nothing compares it with this
crate."

So TLC proves things about a model that may have drifted from the code, and nothing
would notice the drift.

## Decisions

Taken 2026-11-21.

1. **Turn-end cancels get one journal event per call.** Without it a cancelled call
   looks like one nobody touched, and the trace would have to let cancels happen
   unseen. This lands as its own first commit (step 0), before any trace work.
2. **Real journals come from heartbox exports only.** They exist, they are
   repeatable, and each can be recorded with its hash. A periodic export from the
   running control plane touches a live service; it can be proposed later, read-only,
   once the gate has shown it rejects the four altered journals.
3. **Base branch: `feat/integration-candidate`**, as for PR #19. Not main.

## What to build

Trace validation: take a journal from a real run and ask TLC whether that sequence
of events is a behavior the model allows. If it is not, either the code did
something the model forbids (a bug) or the model no longer describes the code
(drift). Both are worth knowing.

0. **Per-call cancel event.** `Threads::finish` writes one event per call it cancels
   or marks uncertain, in the same transaction as the bulk update. Update the recorded
   journal fixture and replay tests to match, and add a red proof under
   `tests/mutations/` that drops the event.

1. **Event map.** Every action in the model's `Next` falls into exactly one class:

   - **seen:** a journal event says it happened;
   - **recorded elsewhere:** another durable record says it happened (a table or log
     to be named per action);
   - **unseen:** nothing records it.

   No action whose effect the journal records may be unseen. In particular `Starts`,
   `Approves`, `Denies`, `Refused`, `Answers`, `RunsAgain`, `Reattached` and, after
   step 0, the turn-end cancels are always seen. First guess for the seen class, to
   be confirmed against the code that writes each event:

   | Journal event | Model action |
   | --- | --- |
   | `tool.pending` | `Waits` |
   | `tool.approved` | `Approves` |
   | `tool.denied` with `rule`, written by the system | `Refused` |
   | `tool.denied` without `rule`, written by a person | `Denies` |
   | `tool.started` (with `admitted_by`) | `Starts` |
   | `tool.replayed` | `RunsAgain` |
   | `tool.reattached` | `Reattached` |
   | `tool.answered` | `Answers` |
   | `tool.result` | the call settling (to check which action) |
   | `turn.*` | the turn-ending actions (to check one by one) |

   **A denial is never ambiguous.** `tool.denied` has two writers today:
   `Threads::decide` (`threads/mod.rs`), a person's decision, with `session` in the
   payload; and `calls::refuse_by_rule` (`threads/calls.rs`), a team rule, written by
   the system with `rule` in the payload. The trace maps by that shape and fails on an
   event that matches neither or both. If step 1 finds a third writer, or the shape
   turns out not to separate them, add an explicit field to the event instead of
   letting the trace accept both.

2. **Trace spec.** A `TraceApprovalFlow.tla` that extends `ApprovalFlow` and allows
   each step only if it matches the next journal line. A small script turns an
   exported journal into a generated `.tla` module that holds the trace as a
   sequence constant. (TLC's `Json` module would read the journal directly, but it
   ships in the CommunityModules jar, which `scripts/tlc.sh` does not fetch.)

   **Unseen steps are capped.** If any number of unseen steps could fall between two
   lines, the checker could explain away a missing `tool.started`. So:

   - a constant `MaxUnseen` bounds the unseen steps between two journal lines, and
     the gate runs with the smallest value the known-good journals need;
   - a recorded-elsewhere action may occur only where its other record says it did;
   - a failing or passing run reports how many unseen steps each gap used, so a
     rising count is visible in review.

3. **Known positive first.** Run it on
   `crates/hearth-control/tests/fixtures/approval_path_journal.json`, which must pass,
   and on the four altered journals that already fail the replay test, which must
   fail. Also add one altered journal with a `tool.started` removed, which must fail
   at the chosen `MaxUnseen`. A checker that has not been shown to fail on a bad
   journal proves nothing.

4. **Real journals.** Then run it on heartbox exports
   (`crates/hearth-cli/src/heartbox/export_journal.rs`), recording each export's hash
   with its result. Keep only event kinds, call ids, states, `admitted_by`, `rule`
   and the writer, never arguments or results.

5. **Gate.** `scripts/gate-approval-conform.sh`, check-only, through the
   `scripts/tlc.sh` the flow gate already uses. It prints PASS or FAIL per step and
   replays its red proofs. A trace that fails prints the journal line where the model
   and the run disagree.

## Remaining gaps

These limit what a passing trace can show:

- **`Threads::finish` writes in bulk, outside the typed path.** Step 0 makes each call
  it touches visible; the write itself still does not go through `hearth-approval`.
- **`kind` is given to the model, not derived.** A trace can check that a call
  journaled as a read was replayed within the limit, but not that it really was a
  read.
- **Other approval paths are out of scope**, as they are for the model: provider-
  native sessions, the purchase broker, guest egress, the improvement critic, and the
  verify and loop-exit commands that run with no call row.

## Tooling

Use TLC through the existing `scripts/tlc.sh`. With the trace generated as a `.tla`
module, this needs only the `tla2tools.jar` that script already pins; reading JSON
directly would add the CommunityModules jar, pinned and hashed the same way.
everystate (`mattzcarey/everystate`, Rust, has a `conform` command) can be tried
later beside it, but it is nine days old (created 2026-11-12) and its claims are
untested here, so it should not be the gate.

## Done means

- Step 0 is merged with its red proof.
- The event map classifies every action in `Next`, and each seen row was checked
  against the code that writes the event.
- The fixture journal passes; the four altered journals and the one missing
  `tool.started` fail, with output recorded.
- At least one heartbox export was checked, with its hash and result recorded
  either way.
- The gate script exists and is documented in `docs/formal/README.md`. That README's
  "nothing checks that they still agree" line is updated to say exactly what is now
  checked and what is still not.

Stop points: after step 0, after the event map (step 1), after the known-positive
run (step 3), and before merging.

## Step 0 as built

2026-11-21, commit `cd84b430`.

- `Threads::finish` (`threads/run.rs`) cancels unstarted calls with
  `UPDATE … RETURNING` and writes one `tool.cancelled` event per call
  (`{call_id, tool, state: "cancelled"}`), in reply order, in the same transaction
  and before the turn's end event. Running calls still get their `uncertain`
  `tool.result`. All of these events are published after the commit, in order.
- The model and memory see no change: `run_messages` and `turn_entries` skip kinds
  they do not read. The console's event fold skips it too.
- `tests/approval_path.rs`: the replay accepts `tool.cancelled` for a proposed, held
  or approved call (as the row's trigger allows) and refuses it for a running one.
  `a_cancelled_turn_journals_each_call_it_never_started` cancels a real turn with
  one call held and one behind it, and checks both events, their place before
  `turn.cancelled`, and the replay.
- Red proof: `tests/mutations/approval-path-turn-end-cancels-are-journaled` keeps the
  cancel and drops the events.

**Runs**, in fcnest (Linux aarch64, `-j 1`, Postgres and the test sshd), on a tree
identical to `cd84b430`: `approval_path` 11 passed, `thread_tools` 43, `threads` 27,
`thread_properties` 2, `tool_replay` 7. `regression-mutation-check.sh
approval-path-turn-end-cancels-are-journaled` on the committed tree: CAUGHT (the check
passed clean and failed with the defect, matching `expect`). `rustfmt --check` on the
two Rust files: clean.

**Not run:** clippy (fcnest had 3.4 GB free, too little for a separate check build),
the rest of the `hearth-control` suites, and the console tests.
