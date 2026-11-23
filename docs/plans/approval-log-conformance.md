# Approval path: check real journals against the model

**Status:** step 0 built 2026-11-21 (see [Step 0 as built](#step-0-as-built)); step 1,
the event map, written 2026-11-21 as
[approval-flow-events.md](../formal/approval-flow-events.md); step 2, the trace spec,
built 2026-11-21 (see [Step 2 as built](#step-2-as-built)); step 3, the known
journals, run 2026-11-21 (see [Step 3 as run](#step-3-as-run)); step 4 run
2026-11-21 on harness journals, as the owner chose (see [Step 4 as run](#step-4-as-run));
step 5, the gate, built 2026-11-21 (see [Step 5 as built](#step-5-as-built)). All
steps are done; merging is the last stop point. Written from
`feat/integration-candidate` at `bbd955ce` (PR #19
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
   *Correction (step 4):* `export_journal.rs` is the receipt log of heartbox file
   exports, not a journal export. The heartbox journals that exist are the two
   recorded in `docs/verification/`, both too old to check. The owner chose journals
   from the test harness instead; see [Step 4 as run](#step-4-as-run).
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

4. **Real journals.** Then run it on real journals (`thread_events` rows, as the
   heartbox evidence in `docs/verification/` records them), recording each one's hash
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
  either way. *Met differently:* both recorded heartbox journals were checked and
  refused as too old (hashes in Step 4); harness journals, the owner's choice, were
  checked instead.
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

## Step 2 as built

2026-11-21. Model commit `70105f1f`; trace spec, converter and runner in the commit
after it.

- **Model** (`ApprovalFlow.tla`): `Finish` journals `cancelled` per unstarted call;
  `Reattached` and `MarkedUncertain` journal `reattached`; new action
  `ReattachLosesAccess`; new invariant `CancelledRowIsJournaled`. The turn-end red
  proof's patch was rebased onto the new `Finish`. TLC on `ApprovalFlow.cfg`:
  12,675,998 distinct states, no error. `regression-mutation-check.sh` on the 8
  `approval-flow-*` red proofs, on the committed tree: all 8 caught.
- **Trace spec** (`TraceApprovalFlow.tla`): extends the model. Each step's journal
  records, then its turn event, must be the next lines of the trace; a step with no
  line counts as unseen, at most `MaxUnseen` in a row. TLC reports acceptance as a
  violation of `TraceNotDone`.
- **Converter** (`scripts/approval_trace.py`, tests in
  `scripts/test_approval_trace.py`): cuts a journal into model replies, maps events
  as `approval-flow-events.md` says, narrows each call's kind from its events, and
  refuses what the model does not cover.
- **Runner** (`scripts/approval-conform.sh JOURNAL [--max-unseen K]`): PASS or FAIL
  per reply, with the first line no behaviour matched.

**Runs**, on macOS with TLC 1.7.4:

- `python3 -m unittest scripts/test_approval_trace.py`: 15 passed.
- The fixture `approval_path_journal.json`: all 6 replies PASS at `MaxUnseen` 1,
  2 and 3. At 0, five replies FAIL (a rule set before the turn, or the call reaching
  the machine, is an unseen step), so the default is 1.
- One bad journal as a first check (step 3 does this properly): the fixture without
  c5's `tool.approved` FAILs reply 5 at the gated `started`.
- A cancel-while-waiting journal with turn events: PASS; the same without
  `turn.cancel_requested`: FAIL at the first `cancelled`.

**What the fixture cannot show.** Its recording (`recorded()` in
`tests/approval_path.rs`) keeps neither turn events nor `reconciliation_required`,
so its replies are checked with turn steps unseen and every result's `rec` false.
Real exports (step 4) carry both.

**Not done here:** an `admitted_by` policy is checked only as person or not; a rule
change is an unseen step, since audit rows are not in the export.

## Step 3 as run

2026-11-21. The known journals and what each must do are in
[`docs/formal/traces/README.md`](../formal/traces/README.md): the fixture and one
hand-written cancel must pass; seven altered journals must fail.

**Two bad journals passed at first.** Both got through because the checker knew less
than the Rust replay does:

- `bad-outside-call-on-a-policy`: with no `tool.pending`, nothing in the journal said
  `deploy` leaves the machine, so the checker let it be a write that runs on `auto`.
  Fixed in the code: `tool.started` now journals the call's `class`, in `execute` and
  `run_again` (`threads/calls.rs`), and the converter narrows a call's kind by it. The
  fixture's four `tool.started` events gain `class`.
- `bad-start-for-other-arguments`: the converter did not compare an event's tool and
  arguments with the proposal. It now does, as `replay` in `tests/approval_path.rs`
  does, and fails the journal before TLC (exit 1).

**Runs**, after the fixes:

- `scripts/approval-conform.sh` on each: both good journals PASS; all seven bad ones
  FAIL, each at the reply and line the README lists.
- `python3 -m unittest scripts/test_approval_trace.py`: 18 passed.
- fcnest (Linux, `-j 1`, Postgres and the test sshd): `approval_path` 11 passed,
  `tool_replay` 7 passed.
- Red proof for the field, by hand: with the two `class` lines taken out of
  `calls.rs`, `a_real_runs_journal_is_the_recorded_one` failed (exit 101, "journals
  these calls differently from the recording"); with them back, it passed. No
  `tests/mutations/` entry was added for it.

**Still not covered:** a journal with a lost-access reattach, a replay, a recovery or
a reconciliation. The fixture has none, and none was written by hand. Real exports
(step 4) are where those should come from.

## Step 4 as run

2026-11-21. No real journal written by the current code existed to check, so the
owner chose the first option below: journals from the test harness.

**What was looked for.** The plan named `crates/hearth-cli/src/heartbox/export_journal.rs`
as the source, without checking it; it is the receipt log of heartbox file exports
(before and after images for undo), not a thread journal. The real `thread_events`
journals in the repository are two heartbox runs:

| Journal | sha256 | Threads | Tool calls | Result |
| --- | --- | --- | --- | --- |
| `docs/verification/heartbox-2026-10-25/live/evidence/real-heartbox-882e2ee6-…/journal-and-usage.json` | `b723694f…ccfe388c` | 3 | 2 | refused: `tool.started` has no `admitted_by` |
| `docs/verification/heartbox-autonomous-wakeup-2026-10-27/final/post-wakeup-journal.json` | `28b96ec2…53572cae` | 1 | 4 | refused: `tool.started` has no `admitted_by` |

Both were recorded before `admitted_by` (PR #19, 2026-11-19), `tool.cancelled`
(step 0) and `class` on `tool.started` (step 3). Their `tool.started` events carry
only `call_id`. The `real-model-journey` files hold per-scenario summaries with no
call ids. The live instance's latest deploy notes (`~/.hearth-live/deploy-*`) are
from 2026-10-31, so an export from it would lack the same fields.

**Built meanwhile.** The converter reads the export format: `thread_events` rows, put
in `seq` order, and a file of threads, each checked on its own. It checks a denial's
writer: a rule's refusal must be written by the system and a person's denial by a
user. Converter tests: 22 passed. Every known journal of step 3 still gives its
known answer.

**Options for the source** (the owner chose 1):

1. Journals from the current control plane in the test harness (real Postgres, HTTP
   API, real SSH tools, a scripted model), written as full rows, for the paths no
   journal covers yet: a replay, a recovery, a reconciliation, a lost-access
   reattach. No live service is touched. They are not production traffic.
2. Redeploy the live instance with this branch, then export real threads read-only
   through `GET /api/v1/threads/{id}/events`. Touches the live service.
3. Check the old journals with `admitted_by` unknown, letting a start be gated or
   not. Weaker: it cannot catch a start a person never approved.

**Harness journals.** Nine existing tests in `thread_tools.rs` and `detached_calls.rs`
now call `World::export_journal`, which writes their journal only when
`HEARTH_APPROVAL_JOURNALS` is set. Run in fcnest, they wrote the nine journals in
[`docs/formal/traces/harness/`](../formal/traces/harness/). They cover recovery, a
replay, a replay given up at the limit, a replay refused by a new deny rule,
reconcile endings, detached calls collected and lost, a cancel racing recovery, and
an uncertain call held for a person when issued again.

**Runs:**

- fcnest (Linux, `-j 1`): `thread_tools` 43 passed (the filter did not apply, so all
  ran); `detached_calls`' three tests passed, run by name. Mac disk stayed at 4.3 to
  4.4 GiB free, under a guard set to stop the build at 1.5 GiB.
- All nine harness journals PASS at `MaxUnseen` 1.
- Four bad journals made from them FAIL where each goes wrong: a replay with no
  recovery, a write run again, a read given up after one replay, a turn completing
  past a reconcile ([traces README](../formal/traces/README.md)).
- Across all 22 journals (11 good, 11 bad), each gives its known answer.
- Converter tests: 23 passed. Building one bad journal by hand repeated two `seq`
  numbers and reordered it; the converter now refuses a journal that repeats a
  `seq`.

**Still not covered:** a lost-access reattach (`ReattachLosesAccess`), which no test
drives, and production traffic, which waits for a redeploy (option 2).

## Step 5 as built

2026-11-21. `scripts/gate-approval-conform.sh` prints PASS or FAIL for:

- the converter's tests;
- every journal under `docs/formal/traces` having an expected answer in
  `docs/formal/traces/expected.tsv`;
- each known journal giving that answer. A bad journal must fail at its listed reply
  and line, or before TLC where listed, not anywhere;
- without `--quick`, the red proofs `tests/mutations/approval-conform-*`: a start's
  arguments not compared with the proposal, its `class` ignored, a person's approval
  not read as gated, and the model's turn end not journaling cancels.

`docs/formal/README.md` now says what checks the model against the code (journals,
for the paths they take) and what does not (the crate directly, production
journals, a lost-access reattach). `docs/verification/approval-path.md`'s Trusted
entry for the model says the same, and `docs/decisions/approval-flow-spec.md` has a
dated entry with the decisions.

**Runs**, on macOS on the committed tree:

- `scripts/gate-approval-conform.sh --quick`: 24 PASS, about 58 s.
- `scripts/gate-approval-conform.sh`: 25 PASS, exit 0, 1 min 37 s. Red proofs: 4 of
  4 caught. Its first run failed: the argument defect, `if False and A or B`, still
  raised on `B`, so it changed nothing and survived. Replaced by a defect that drops
  the raise, it is caught.
- The unseen-step cap has no red proof: raising `MaxUnseen` to 50 rejects every bad
  journal still. The model's bounds on generations and admin changes already limit
  unseen steps, and with turn events known an unseen step cannot stand in for a line.

**Not done:** checking production journals (needs the live instance redeployed with
this branch), a journal with a lost-access reattach (no test drives it), and running
the gate before a push.

**Later, 2026-11-21:** Hearth has no `scripts/check-before-push.sh`; that name is
HSM-II's. Hearth's push check is `.githooks/pre-push`, which now runs the quick gate
on pushed commits that change the checker, the model or its journals
(`scripts/approval-conform-pre-push.sh`, branch `feat/pre-push-approval-conform`).

