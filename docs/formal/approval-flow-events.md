# Approval flow: journal events and model actions

Step 1 of [checking real journals against the model](../plans/approval-log-conformance.md).
For every action in `Next` of [`ApprovalFlow.tla`](ApprovalFlow.tla): what in Hearth
records that it happened. Read from the code at `cd84b430` on 2026-11-21. Each row
names the function that writes the record; line numbers are left out because they
move.

Every action is in exactly one class:

- **seen:** a `thread_events` row says it happened;
- **elsewhere:** another durable record says it happened, not in the thread's journal;
- **unseen:** nothing durable records it.

## Seen

| Model action | Journal events, in order | Written by | How the trace tells it apart |
| --- | --- | --- | --- |
| `Waits(g)` | `tool.pending` | `Threads::execute` (`threads/calls.rs`) | the only writer of `tool.pending` |
| `Starts(g)` | `tool.started` without `attempt` | `Threads::execute` (`threads/calls.rs`), committed with the row's `running` | `admitted_by = "person"` is the model's `gated`; any policy name is not. Since step 3 it carries `class` (inside or outside), so a call's kind is known even when it was never held |
| `Refused(g)` | `tool.denied` with `rule`, then `tool.result` with `denied` | `calls::refuse_by_rule`, called from `execute` | the call was `proposed` or `approved` |
| `ReplayRefused(g)` | the same two events | `calls::refuse_by_rule`, called from `run_again` | the call was `running` |
| `RunsAgain(g)` | `tool.replayed`, then `tool.started` with `attempt` | `Threads::run_again` (`threads/calls.rs`) | the only writer of `tool.replayed` |
| `RecordsResult(g)` | `tool.result` with `state` `done`, `failed` or `cancelled` | `Threads::finish_call` through `call_result` (`threads/calls.rs`) | the call was `running` and this generation started it; `failed` with `reconciliation_required` is the model's `failed_rec` |
| `GivesUp(g)` | `tool.result` with `state = "failed"` | `resolve_calls` through `call_result` | the call was `running` and the journal already holds `MaxReplays` `tool.replayed` for it |
| `MarkedUncertain(g)` | `tool.result` with `state = "uncertain"` and `reconciliation_required`; first `tool.reattached` with `found = "lost"` if the call was detached | `resolve_calls` through `call_result`; `Threads::reattach` | the call was `running` when a later generation found it |
| `Reattached(g)` | `tool.reattached` with `found = "ended"`, then `tool.result` with `done` or `failed` | `Threads::reattach`, then `finish_call` | the only writer of `tool.reattached` |
| `ReattachLosesAccess(g)` | `tool.result` with `state = "failed"`, no `tool.reattached` | `Threads::reattach` through `call_result` | the call was `running`, a write, and the starter had lost access; added to the model in step 2 |
| `Approves(c)` | `tool.approved` | `Threads::decide` (`threads/mod.rs`) | the only writer |
| `Denies(c)` | `tool.denied` with `session` and no `rule`, written by a person, then `tool.result` with `denied` | `Threads::decide` | no `rule` and a person as actor |
| `Answers(c)`, answered | `tool.answered`, then `tool.result` with `done` | `Threads::answer` (`threads/questions.rs`) | the only writer of `tool.answered` |
| `Answers(c)`, refused | `tool.denied` with `rule`, then `tool.result` with `denied` | `calls::refuse_by_rule`, called from `answer` | the call was `pending_approval` and asks a question |
| `RequestsCancel` | `turn.cancel_requested` | `Threads::cancel` (`threads/mod.rs`) | the only writer for a person's cancel |
| `SetsMode(m)` | `thread.mode` | `Threads::update_settings` (`threads/mod.rs`) | the only writer |
| `CancelEnds(g)` | `tool.cancelled` per unstarted call, `tool.result` `uncertain` per running one, then `turn.cancelled` | `Threads::finish` (`threads/run.rs`) | `turn.cancelled` while the thread was running |
| `EndsWaiting` | the same, then `turn.cancelled` | `Threads::end_waiting` through `finish` | `turn.cancelled` while the thread was waiting for approval |
| `AccessEnds(g)` | the same, then `turn.stopped` with a reason | `finish` with `Ending::AccessLost` | the thread goes to `paused_access`; the other `turn.stopped` (budget, execution block) are outside the model |
| `ReconcileEnds(g)` | the same, then `turn.failed` with the `RECONCILIATION` error | `finish` with `Ending::Failed` | the error text |
| `RunErrors(g)` | the same, then `turn.failed` with any other error | `finish` with `Ending::Failed` | the error text |
| `Completes(g)` | `turn.completed` | `Threads::complete` (`threads/run.rs`) | the only writer |
| `Recovers` | `turn.resumed` | `Threads::recover` (`threads/recovery.rs`) | written only when the thread is not execution-blocked; blocked threads are outside the model |

`Claim` is not an action of its own: it is part of `Recovers`, `Approves`, `Denies`
and `Answers`, and is seen with them.

## Elsewhere

| Model action | Record | Written by |
| --- | --- | --- |
| `SetsRule(c, r)` | an audit row for `ManageApprovalRules`, naming the rule | `service/approval_rules.rs` |
| `LosesAccess` | an audit row for `ManageMembers` (role change or removal) or `Share` (grant revoked) | `service.rs`. Also `machine_accounts.reprovision_required` (`people.rs`): whether that is audited is not checked yet |

These are team-wide, not per thread. The trace may place them only between the
journal lines whose times bracket the audit row.

## Unseen

| Model action | Why nothing records it | What bounds it |
| --- | --- | --- |
| `ReachesMachine(g)` | the call reaching the machine writes no event; its result does | at most one per started call (`did`), and only before that call's result |
| `WorkerStops(g)` | a process dying or giving up writes nothing more | at most one per generation; generations are bounded by `Recovers` and the decisions that claim |
| `LeaseExpires` | `lease_expires_at` is overwritten, not logged | at most one per lease: only `Claim`, which is seen, makes the lease live again |
| `PausesAgain(g)` | `pause` only sets `threads.state` back to `waiting_approval` | follows a `Recovers` with the first open call already `pending_approval`; at most one per generation |

None of these changes a call's state or the journal in the model, and none is a step
whose effect the journal records. So an unseen step cannot stand in for a missing
`tool.started`, `tool.result` or decision.

## Where the model and the code differ

Found while making this map, and settled in step 2 (model commit `70105f1f`, trace
spec `TraceApprovalFlow.tla`). How each was settled follows it.

1. **`Finish` journals no cancel.** Since step 0 the code writes `tool.cancelled` for
   each call a turn's end cancels. The model's `Finish` appends only the `uncertain`
   results. The model needs a `cancelled` event there.
   *Settled:* the model's `Finish` now journals a `cancelled` record per unstarted call
   before the `uncertain` results, and `CancelledRowIsJournaled` holds.
2. **`tool.reattached` is not in the model.** The code writes it before the result
   when it collects a detached call. The model's `Reattached` and `MarkedUncertain`
   append only the result. Either add the event to the model or let the trace consume
   `tool.reattached` as part of the next step.
   *Settled:* in the model. `Reattached` journals `reattached` then its result;
   `MarkedUncertain` may journal `reattached` first for a write.
3. **The model's journal has no turn events.** It is "restricted to tool-call events".
   The `turn.*`, `turn.cancel_requested` and `thread.mode` rows map to changes of
   `thread`, `cancelReq` and `mode`, not to journal entries.
   *Settled:* by mapping. The trace spec gives each action the turn event it leaves
   (`Mark`), after its journal records, when the export kept turn events.
4. **`reattach` can end a run on lost access** with a `failed` result and no
   `tool.reattached`. The model reaches that state only through `Reattached` and then
   `AccessEnds`. Check whether that order is what the journal shows.
   *Settled:* in the model, with `ReattachLosesAccess`. No journal with this path has
   been checked yet.
5. **`Recovers` on a blocked thread writes no `turn.resumed`.** Blocked threads are
   outside the model ("legacy execution-blocked threads" in the README), so a trace
   containing one should be refused, not explained.
   *Settled:* `scripts/approval_trace.py` refuses a journal with an execution-blocked or
   budget stop.
