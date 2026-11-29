# Fleet landing review gate

Requested by the owner on 2026-10-29, answering the 100-worker question: "Require review before landing for all." Today `fleet/worker.rs` `integrate_received` prepares, verifies and publishes a received proposal with no person involved (`integrator.publish`, then `git merge --ff-only` in `integration_scripts.rs`). The uncommitted capacity raise (`max_parallel` 4 → 100, migration `0073_fleet_capacity.sql`) stays out of the branch until this gate lands.

## Where the gate goes

Between `dispose_received` and `integrate_received` (`worker.rs`, after `store.submit`). At that point:

- the proposal is an immutable bundle with an `ArtifactReceipt`, independent of the worker VM, which has already been stopped and deleted;
- no integration row exists yet, so a waiting proposal is outside the per-repository busy set (`store.rs` `prepare_integration`: `fleet_integrations.state IN ('preparing','verified','uncertain')`) and does not block other landings;
- nothing has to survive a restart except the receipt that is already stored. Verification runs after approval, so the trap "`VerifiedCandidate` cannot be rebuilt from JSON" (`integration_recovery.rs`) never comes up.

Gating after verification would make the reviewer look at a verified commit. But the candidate would then have to be parked inside the busy set, or re-prepared and re-verified anyway after approval. The reviewer reviews the change; verification stays a mechanical gate that runs after approval.

## Shape

1. **Migration (next free number; inspect `db.rs` immediately before choosing).**
   - Add an attempt state `awaiting_review` to the attempt and item CHECKs and to the immutability triggers' allowed transitions.
   - Add `fleet_reviews(attempt_id, epoch, decided_by, decision CHECK IN ('approved','rejected'), reason, decided_at)`, unique per attempt and epoch, append-only.
   - Add `fleet_runs.require_review boolean NOT NULL DEFAULT true`. No API sets it false in this change.
2. **Worker.**
   - After disposal, `store.await_review(a)` moves `submitted` to `awaiting_review`, releases the lease, records an event and returns.
   - The worker exits.
   - Lease recovery (`recovery.rs`) ignores `awaiting_review`.
3. **Decision.**
   - `POST /api/v1/fleet/attempts/{id}/review {decision, reason}`, from a human principal who is editor or owner of the run's team. The fleet coordinator and workers are refused.
   - On approval, the attempt goes back to `submitted` with a fresh lease epoch, and the supervisor re-claims it.
   - On rejection, the attempt is `failed` with the reason, and the task stays open.
4. **Resume.**
   - The supervisor claims approved `submitted` attempts and calls `integrate_received` with the stored proposal and receipt. The receipt is re-checked by `check_receipt`, as recovery already does.
   - Capacity and path holds are unchanged: a reviewed-but-unlanded item still holds its paths, and once its worker environment is destroyed it no longer counts against `max_parallel` (`store.rs` capacity queries).
5. **Surfaces.**
   - Thread/task API and the console task panel show "awaiting review" with the proposal diff link and approve/reject buttons.
   - The `fleet` tool tells the coordinator that the attempt is waiting on a person.

## Proof

- **PostgreSQL tests:** a received proposal parks and does not publish; approval by an editor publishes; rejection fails the attempt and leaves the task open; the coordinator principal is refused; a parked proposal does not block another repository's or another proposal's landing; a restart while parked loses nothing.
- **Red proofs:** delete the park call and a test sees an unreviewed publish; drop the principal check and the coordinator approval succeeds.
- **Fresh and upgrade migration runs**, then a Linux run through `scripts/lima-dev.sh`.

Owner approval of this shape: pending. Status 2026-11-06: implemented in the
working tree (migration 73, store park/decision/claim, worker park and resume,
supervisor dispatch, review route), and both red proofs now stand, run on this
tree against PostgreSQL 16.15 in `fcnest` — removing the park gate lands a
proposal as `integrated` instead of `awaiting_review`, and removing the
machine-grant check lets a viewer approve. `fleet_store` is 28/28 green and the
park test 1/1 green on the same tree
([evidence](../verification/fleet-landing-red-proofs-2026-11-06/README.md)). The
rest of `hearth-control` has not been run here, and owner approval is still
pending.

On 2026-10-29 an omp review session took the raise out of the working tree to
match the rule above, before this gate exists. Both halves are preserved at
`.git/omp-preserved/fleet-capacity-raise/` (`tracked.diff` applies cleanly to
`10f2e7c`; `0073_fleet_capacity.sql` sits beside it). Reapply them when the
gate lands.

## Implementation detail (2026-10-29)

Written after reading the seams below. It resolves the two questions the shape
left open — which migration number, and how a parked proposal is resumed after
its worker VM is gone — and it names the exact touch points.

### Migration number

`db.rs` registers through `version: 72` (`task_evidence`), so this gate takes
**73**. `migrations/0073_fleet_capacity.sql` used 73 before it was taken out of
the tree; when the capacity raise returns, it must renumber to the next free
value and re-register. Do not land both as 73.

### DDL

```sql
ALTER TABLE fleet_runs
  ADD COLUMN require_review boolean NOT NULL DEFAULT true;

ALTER TABLE fleet_attempts DROP CONSTRAINT fleet_attempts_state_check;
ALTER TABLE fleet_attempts ADD CONSTRAINT fleet_attempts_state_check
  CHECK (state IN ('provisioning','executing','submitted','verifying',
                   'awaiting_review','integrated','failed','cancelled','uncertain'));

ALTER TABLE fleet_items DROP CONSTRAINT fleet_items_state_check;
ALTER TABLE fleet_items ADD CONSTRAINT fleet_items_state_check
  CHECK (state IN ('queued','provisioning','executing','submitted','verifying',
                   'awaiting_review','integrated','failed','cancelled','uncertain'));

CREATE TABLE fleet_reviews (
  id uuid PRIMARY KEY,
  attempt_id uuid NOT NULL REFERENCES fleet_attempts(id) ON DELETE RESTRICT,
  epoch bigint NOT NULL CHECK (epoch > 0),
  decided_by uuid NOT NULL REFERENCES users(id) ON DELETE RESTRICT,
  decision text NOT NULL CHECK (decision IN ('approved','rejected')),
  reason text CHECK (length(reason) <= 2000),
  decided_at timestamptz NOT NULL DEFAULT clock_timestamp(),
  UNIQUE (attempt_id, epoch)
);
CREATE TRIGGER fleet_reviews_append_only BEFORE UPDATE OR DELETE ON fleet_reviews
  FOR EACH ROW EXECUTE FUNCTION threads_append_only();
```

The exact `CHECK` constraint names must be read from `0052_fleet.sql` when
writing the migration; the names above follow PostgreSQL's `<table>_<column>_check`
default for the inline checks seen there, and `0072` already depends on that
naming for `task_events_kind_check`.

### State machine

| Step | Attempt | Item | Lease |
|---|---|---|---|
| worker submits | `submitted` | `submitted` | held |
| environment destroyed, `require_review` | `awaiting_review` | `awaiting_review` | released (expiry ignored) |
| approve | `awaiting_review` | `awaiting_review` | unclaimed |
| supervisor claims an approved park | `awaiting_review` | `awaiting_review` | re-held, same epoch |
| reject | `failed` | `failed` | released |

`recovery.rs:113` scans `('provisioning','executing','submitted','verifying')`
for expired leases. `awaiting_review` is deliberately absent, so a park is never
settled as uncertain; keep it absent.

### Resume without the worker

Confirmed from `worker.rs:470-500` and `store.rs:350-400`:

1. `store.submit` persists `proposal_head`, `base_head` and the whole
   `ArtifactReceipt` jsonb; the bundle it names lives under the run's
   `artifact_root` on the canonical home, not in the VM.
2. So a resumed attempt rebuilds everything:
   `Proposal { task: Some(attempt.task), attempt, epoch, base: attempt.base_head,
   head: attempt.proposal_head, allowed_paths: attempt.paths }` from the
   attempt and item rows, and `ArtifactReceipt` from the stored jsonb.
3. `integrator.prepare(&proposal, &receipt, epoch)` then behaves exactly as in
   the first pass. Re-check the receipt with `check_receipt` first, as
   `integration_recovery.rs` already does.
4. Nothing accumulated in memory survives the park, and nothing needs to:
   verification runs after approval, so `VerifiedCandidate` (which cannot be
   rebuilt from JSON) is never persisted.

### Touch points

- `fleet/store.rs`: `await_review(&Attempt) -> Result<()>` (submitted →
  awaiting_review, item likewise, release lease, `fleet.at_review` event);
  `decide_review(&Principal, attempt, decision, reason)` (append the review,
  event; on reject also fail the attempt and item);
  `claim_reviewed(run, holder, lease_secs) -> Result<Option<Attempt>>`
  (attempts parked with an `approved` review for their epoch, losing nothing
  from the existing capacity query — a destroyed environment already stops
  counting);
  `approved_review(attempt, epoch)` for the worker's own idempotence.
- `fleet/worker.rs`: after `dispose_received`, branch on
  `runs.require_review` — `await_review` and return instead of
  `integrate_received`. Add `resume_reviewed(a, ...)` that skips provisioning
  and calls `integrate_received` with the rebuilt proposal and receipt.
- `fleet/supervisor.rs`: after `claim_next` returns `None`, try
  `claim_reviewed`; on `Some`, run `resume_reviewed`.
- `fleet/http.rs`: `POST /api/v1/fleet/attempts/{id}/review` with
  `{decision, reason}`. Authority: a person who is editor or owner of the run's
  team; the coordinator and worker principals are refused by construction (they
  have no user id).
- `fleet/failures.rs` and the console: show `awaiting_review` with the proposal
  diff link and approve/reject; the `fleet` tool tells the coordinator the
  attempt waits on a person.

### Tests and red proofs

PostgreSQL tests, in the style of `tests/fleet_store.rs`: a received proposal
parks and publishes nothing; approval then publish succeeds; rejection fails the
attempt and leaves the task open; the coordinator principal is refused; a parked
proposal blocks neither another repository nor another proposal; a restart while
parked loses nothing and resumes from the stored receipt.

Red proofs: delete the park call → an unreviewed publish is observed; drop the
principal check → a coordinator approval is accepted.
