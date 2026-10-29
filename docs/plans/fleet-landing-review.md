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

Owner approval of this shape: pending.

On 2026-10-29 an omp review session took the raise out of the working tree to
match the rule above, before this gate exists. Both halves are preserved at
`.git/omp-preserved/fleet-capacity-raise/` (`tracked.diff` applies cleanly to
`10f2e7c`; `0073_fleet_capacity.sql` sits beside it). Reapply them when the
gate lands.
