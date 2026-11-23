# Interrupted background work

A queued job that has not been claimed can start normally. Once an operation has crossed a boundary where its effects or usage may have occurred, a lost result is uncertain. Hearth must not silently issue it again. Inspect the recorded job, journal and relevant external state before deciding whether to request new work. These records are not proof that an effect succeeded or failed.

- Teammate asks and routine firings show `uncertain` when a start cannot be established. Their existing threads and messages remain evidence. A late starter is fenced from inserting a new thread after recovery has settled the record.
- An evaluation whose lease expires or whose provider response is ambiguous stops as `uncertain`, without a verdict or automatic replacement call. Its ledger may still receive late observed usage.
- An abandoned or unresolved background compaction blocks another compression for that thread until its finding and separate authorization are recorded. A known live local compaction can still be superseded by a turn.
- A redaction batch or deferred sweep interrupted after it may have written is marked `uncertain`. Its run is fenced; a running run is paused. A batch explicitly fenced before any write can return to the queue. Inspect the run's shard and deferred-thread details before deciding what work is still needed.

The upgrade from the old schema marks unswept deferred rows uncertain because the old scheduler did not record a durable sweep claim. It also preserves pre-existing interrupted starts and running batches as uncertain unless a committed initial message establishes that a thread started.

An operator can record an explicit finding for each kind of uncertain job as described below. A finding alone does not clear an uncertain compaction. Do not edit the database or replay work merely to clear a status. A deliberate new request should follow inspection of the effect and the relevant permissions; the prior record must remain available as evidence.

## Record a finding for a teammate ask or routine firing

An editor of the affected machine can record one finding for an uncertain ask
or firing. Inspect the linked threads and external effects first. Send an
individual authenticated request to `POST /api/v1/job-reconciliations`, for
example:

```json
{
  "job": {"type": "teammate_ask", "ask_id": 42},
  "disposition": "not_started",
  "evidence": "Reviewed the thread history and the remote system."
}
```

For a firing, use `{"type":"routine_firing","firing_id":42}`. Dispositions
are `not_started`, `completed`, and `partially_completed`; evidence is required
and is the person's finding, not independent proof. The record is write-once,
with the actor and time recorded, and participates in secret redaction. Read it
with `GET /api/v1/job-reconciliations?job_type=teammate_ask&job_id=42` (use
`routine_firing` for a firing). Only authorized machine editors can read it.

Recording a finding does not change the original uncertain job, start a thread,
or queue a replacement. If new work is appropriate, request it separately and
explicitly. Evaluation, compaction, and redaction findings use the same endpoint as described below.

## Findings for evaluations, compactions, and redaction work

Use the same authenticated `POST /api/v1/job-reconciliations` with the job
identifier from the existing run, call ledger, or redaction run detail:

```json
{"job":{"type":"evaluation","run_id":"RUN_UUID"},"disposition":"partially_completed","evidence":"Reviewed the recorded results and provider usage."}
{"job":{"type":"compaction","model_call_id":42},"disposition":"not_started","evidence":"Reviewed the provider call history."}
{"job":{"type":"redaction_shard","run_id":"RUN_UUID","pass":1,"idx":0},"disposition":"partially_completed","evidence":"Inspected the batch writes."}
{"job":{"type":"redaction_sweep","run_id":"RUN_UUID","thread_id":"THREAD_UUID"},"disposition":"completed","evidence":"Inspected the thread and sweep records."}
```

Only the evaluation starter, the compaction thread starter with current machine
access, or an instance administrator for redaction may record or read the
corresponding finding. Use `GET /api/v1/job-reconciliations` with `job_type` and
`job_key`: respectively the run UUID, the call ID, `RUN_UUID:PASS:IDX`, or
`RUN_UUID:THREAD_UUID`. The evidence is the person's finding, not independent
proof. Unfinished compaction calls are not eligible: they may still be live.

The finding preserves the original uncertain record and does not resume a run,
release the compaction guard, dispatch a provider request, or repeat a redaction
batch or sweep. A new evaluation or redaction run must be explicitly requested
separately after assessing prior effects; cancel a blocked redaction run first
when it prevents a new run. A compaction remains blocked until the separate
authorization below; do not edit the database to bypass that guard.

## Authorize future compaction

After inspecting the provider history and recording a compaction finding, the
thread starter with current machine access can explicitly authorize future
compaction for that call using `POST /api/v1/compaction-authorizations`:

```json
{"model_call_id":42,"confirm_future_automatic_compaction":true}
```

This is consent for later automatic compaction or a later turn to issue a **new
provider request**. The authorization itself does not start a call, and it
neither reuses nor alters the old call. The authorization and actor are kept in
an append-only record and audit event. Read the finding through the existing
`GET /api/v1/job-reconciliations?job_type=compaction&job_key=42` endpoint to see
its authorization. Authorization is permanent for that call. A call that may
still be live cannot be authorized; each other uncertain call remains blocked
until it has its own finding and explicit authorization.
