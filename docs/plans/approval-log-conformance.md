# Approval path: check real journals against the model

**Status:** proposal, 2026-11-21, for the owner to approve before any code. Written
from `feat/integration-candidate` at `bbd955ce` (PR #19 merged). Nothing here has
been built or run.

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

## What to build

Trace validation: take a journal from a real run and ask TLC whether that sequence
of events is a behavior the model allows. If it is not, either the code did
something the model forbids (a bug) or the model no longer describes the code
(drift). Both are worth knowing.

1. **Event map.** One table from journal events to model actions. A first guess from
   the event names and the model's comments, to be confirmed against the code:

   | Journal event | Model action |
   | --- | --- |
   | `tool.pending` | `Waits` |
   | `tool.approved` | `Approves` |
   | `tool.denied` | `Denies` or `Refused` (to check: the event may carry which) |
   | `tool.started` (with `admitted_by`) | `Starts` |
   | `tool.replayed` | `RunsAgain` |
   | `tool.reattached` | `Reattached` |
   | `tool.answered` | `Answers` |
   | `tool.result` | the call settling (to check which action) |

2. **Trace spec.** A `TraceApprovalFlow.tla` that extends `ApprovalFlow` and allows
   each step only if it matches the next journal line. A small script turns an
   exported journal into a generated `.tla` module that holds the trace as a
   sequence constant. (TLC's `Json` module would read the journal directly, but it
   ships in the CommunityModules jar, which `scripts/tlc.sh` does not fetch.) Actions that leave no line (`Claim`,
   `LeaseExpires`, `Recovers`, turn-end cancels) may happen in between, unobserved.

3. **Known positive first.** Run it on
   `crates/hearth-control/tests/fixtures/approval_path_journal.json`, which must pass,
   and on the four altered journals that already fail the replay test, which must
   fail. A checker that has not been shown to fail on a bad journal proves nothing.

4. **Real journals.** Then run it on journals exported from real runs
   (`crates/hearth-cli/src/heartbox/export_journal.rs` is the likely source). Export
   only event kinds, call ids, states and `admitted_by`, never arguments or results.

5. **Gate.** `scripts/gate-approval-conform.sh`, check-only, through the
   `scripts/tlc.sh` the flow gate already uses. A trace that fails prints the journal
   line where the model and the run disagree.

## Gaps already visible from reading

These limit what a passing trace can show. Each needs either an owner decision or a
small logging change first:

- **A cancel at turn end has no event of its own** (approval-path.md, "Not there").
  The trace cannot tell a cancelled call from one that was never touched. One event
  per cancelled call would close this.
- **`Threads::finish` writes in bulk, outside the typed path.** It shows up only as
  the turn's end event.
- **`kind` is given to the model, not derived.** A trace can check that a call
  journaled as a read was replayed within the limit, but not that it really was a
  read.
- **Other approval paths are out of scope**, as they are for the model: provider-
  native sessions, the purchase broker, guest egress, the improvement critic, and the
  verify and loop-exit commands that run with no call row.

## Tooling

Use TLC through the existing `scripts/tlc.sh`. With the trace generated as a `.tla`
module, this needs only the `tla2tools.jar` that script already pins; reading JSON
directly would add the CommunityModules jar, pinned and hashed the same way. everystate (`mattzcarey/everystate`, Rust, has a
`conform` command) can be tried later beside it, but it is nine days old (created
2026-11-12) and its claims are untested here, so it should not be the gate.

## Done means

- The event map is written and each row was checked against the code that writes
  the event.
- The fixture journal passes and the four altered journals fail, with output
  recorded.
- At least one real exported journal was checked, with the result recorded either
  way.
- The gate script exists and is documented in `docs/formal/README.md`. That README's
  "nothing checks that they still agree" line is updated to say exactly what is now
  checked and what is still not.

## Decisions for the owner

1. Add a per-call event for turn-end cancels, or accept unobserved cancels in the
   trace?
2. Where do real journals come from: heartbox exports only, or a periodic export
   from the running control plane?
3. Base branch: `feat/integration-candidate`, as for PR #19?

Suggested stop points: after the event map (step 1), after the known-positive run
(step 3), and before merging.
