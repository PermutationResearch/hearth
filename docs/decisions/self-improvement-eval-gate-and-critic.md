# Self-improvement eval gate and critic

Status (2026-11-03): **the owner decided the critic's shape, authority, read-only meaning and unknown handling** (see "Owner decision" below). The host digest (question 5) and gap 2's option (a) remain open. Nothing here approves building a critic VM or host bridge. What is built, unverified, is under "Built so far".

## What exists

- `improvement::gate(EvalVerdict, CriticVerdict)` (`crates/hearth-control/src/improvement.rs`) was the combinator when this was written. A candidate was retained only with a retained eval and a `pass` critic. Nothing called it. It has since been replaced by `route` (see "Built so far").
- The trace-replay eval harness (`docs/plans/eval-harness.md`, `threads/evals.rs`) already binds:
  - **candidate:** `configuration_digest(tools, config)`, covering prompt text, the tool block and the configuration. `docs/verification/evals/CONFIGURATION` records the code's own digest, and `scripts/eval_verdict_guard.py` refuses a change to it without a passing `improve` or `trim` verdict or a recorded exemption.
  - **suite:** `case_set_digest`, covering each case's id, side, `must_pass` and grader.
  - **model:** `binding(model)`, the digest of `kind|base_url|model`. A passing verdict becomes `StaleVerdict` when the binding changes.
- Fleet already has a person-decided landing review gate (`docs/plans/fleet-landing-review.md`: `awaiting_review`, `fleet_reviews`, `POST /api/v1/fleet/attempts/{id}/review`).
- Heartbox (`docs/plans/heartbox.md`) gives disposable Firecracker/ZFS workers from an operator-prepared clean image, with a committed bundle copied into a fresh workspace, no ambient credentials, and host network policy.
- Model calls from guests go through the host gateway with grants. No provider key enters a VM.

## Binding gaps found

1. **The model binding omits behavior-relevant settings.** `binding()` digests kind, URL and provider model id only. A verdict survives changes to `edit_format` (added on `claude/self-improvement-pr2`), `max_output_tokens`, `prompt_cache` and `context_window_tokens`.
2. **Eval arms use the global tool block.** `threads/evals.rs` builds arms from `self.specs()`, not the per-thread `specs_for`. A model configured with `edit_format = "string_replace"` is offered only the exact-text `edit_file` in threads, but both forms in evals, so its verdict is about a different tool block. Narrowing per model inside the evals is not a local fix. `skill_check` and `team_note_check` compute model-independent candidate digests and compare them against recorded verdicts for any model, so per-model arms would change those digests for such models and break both gates for them.
3. **No host or guest digest.** Trace replay grades one decision without running tools, so it needs none. A critic that runs inside a VM would. Its image digest and its prompt digest would then have to be part of what a gate result is bound to.
4. **No gate record.** Nothing persists "this candidate, on this model binding, against this suite version and grader version, with this critic image and prompt, was retained", so nothing can be rechecked at use time.

Options for gap 2:
- **(a)** Per-model tool blocks everywhere: arms, `skill_check` and `team_note_check` all compute per-model candidate digests.
- **(b)** Refuse evals and verdicts on any model that sets `edit_format`.
- **(c)** Add `edit_format` to `binding()` only when it is set, so existing bindings stay stable. This makes old verdicts stale but still evaluates the wrong block.

**Interim, fail closed (commit `614be25`, unverified):** (b) and (c) together.
- `binding()` includes `edit_format` when it is set. Bindings recorded before it existed are unchanged.
- `start_eval_run` and `eval_verdict` refuse a model with `edit_format`.
- The recheck still reports such a model's stale verdicts but does not queue reruns.

So no verdict can cover a model-specific tool block. A model that sets `edit_format` cannot be gated until (a) is chosen and built. Gap 1's other settings (`max_output_tokens`, `prompt_cache`, `context_window_tokens`) are still outside the binding.

## Critic alternatives

The plan's requirement: a separate critic that holds no credentials, sees the proposed change read-only, and returns `pass`, `concern` or `unknown`. A guest never holds provider keys.

| | A. Control-plane critic call | B. Heartbox critic | C. Dedicated critic microVM + host bridge | D. Person as critic |
|---|---|---|---|---|
| Shape | One schema-constrained model call over the immutable proposal diff, as the eval harness calls models. No guest. | A disposable Heartbox from a critic image, with the proposal bundle copied in read-only and a read-only tool set. Model calls go through the gateway with a critic grant. | A new image with no network at all. A vsock bridge on the host carries only bundle bytes in, gateway-mediated model requests, and verdict JSON out. | The existing fleet landing review: the person's approve or reject becomes the critic's verdict. |
| Credentials in guest | None (no guest) | None (gateway) | None (bridge) | n/a |
| Read-only how | Only text is offered | Filesystem permissions plus tool policy; it can execute code | No writable output except the verdict channel | n/a |
| Can run tests/code | No | Yes | Yes, if the image allows it | Person's choice |
| New code | Small: prompt, schema, call site, journaling | Medium: critic image, grant, tool policy, lifecycle reuse | Large: bridge protocol, host RPC on hearth-host, image, lifecycle | Small: map the review decision to `CriticVerdict` |
| Verification | Mac-runnable unit and DB tests | Linux/KVM run needed | Linux/KVM run plus a bridge fuzz target | DB tests |
| Main risk | The diff is untrusted model input (prompt injection). Mitigated by schema-only output, with any parse failure treated as `unknown` | "Read-only" rests on policy inside a guest that can execute code | The largest new isolation surface to own and audit | No automation |

## Owner decision (2026-11-03)

1. **Shape: A now, D as the fallback.** The critic is one schema-constrained model call over a fixed diff, with no guest VM. Whenever it is unsure, the existing Fleet person review decides.
   - The diff is data. It is fenced off in the prompt, and only an answer that fits the format is accepted: approve, reject or unsure, with reasons. Anything else counts as unsure and goes to a person.
   - **At first the critic may only reject or escalate, never approve on its own.** Every proposal it would pass still goes to Fleet review until its record earns the owner's trust.
   - Move to B only if the critic must run tests, and only after the Linux/KVM proof. C only if critic proposals start coming from untrusted code.
2. **Authority: the initiating person**, the same pattern as routines and keep-rate schedules. It reads no more than that person could, its cost lands on their budget, and it needs no new grant or audit rules.
   - **The critic never inherits that person's approval power.** It can reject or escalate, but its verdict never counts as the person's approval, so no one can approve their own change through the critic.
   - Switch to a separate system identity only if critic results later need to be consistent across people, for example a shared policy check.
3. **Read-only: text only.**
   - The critic sees the proposal diff plus evidence Hearth already produced (test results, journal excerpts), all as fenced text. It cannot run or fetch anything.
   - Hearth builds and freezes the evidence bundle before the critic sees it. The bundle's hash is recorded in the journal with the verdict, so exactly what was judged can be checked later.
   - If the critic needs more files or to run something, it answers unsure and the proposal goes to a person. It never asks for more access.
4. **Unknown: route to person review.**
   - An unknown is never a pass.
   - The proposal waits in Fleet review with the critic's reasons and the frozen evidence attached, and the journal records that a person decided it, not the critic.
   - A proposal left unanswered there expires. It never lands on its own.

Still open:
- **Host digest (question 5):** shape A has no guest, so there is no critic image to bind. The digests to bind are the critic prompt and the evidence bundle hash; whether the hearth-host build belongs too is undecided.
- **Gap 2 option (a):** evaluating model-specific tool blocks is still undecided.

## Built so far (unverified, builds paused)

- **`improvement::route`** replaces `gate`. In the initial phase it has no approving outcome: a critic `pass` and `unknown` both route to person review, and only `concern` rejects on its own. An indeterminate eval still blocks, as before.
- **`improvement::critic`**:
  - `EvidenceBundle::freeze` takes the diff plus test results and journal excerpts, enforces bounds, and computes a length-prefixed sha256 digest over every field in order.
  - A fence marker that occurs nowhere in the bundle.
  - A strict parser: anything outside the schema is `unsure`.
  - The `Critic` model seam: an unavailable model is `unsure`.
  - `CriticReview::journal_payload`, carrying the bundle and prompt digests, the verdict, reasons, route and `decided_by: "critic"`.

- **`threads/improvement_critic.rs`, with provisional migration 0088:**
  - **Scope.** Only Fleet runs marked `improvement_critic` are reviewed. The flag is set at creation, and no API sets it yet.
  - **Claim.** A sweep every 60 seconds claims each unreviewed parked attempt on such a run and opens its review record.
  - **Diff.** The fixed helper `critic_diff_guest.py` renders the diff on the home machine. It verifies the bundle against the receipt digest and unbundles into a temporary repository that borrows the checkout's objects, so it never writes to the checkout. The bundle is frozen with the task as evidence.
  - **Call.** One model call is made as the run's starter, on the coordinator thread's budget, as a `critic` ledger call. It refuses on an evaluation-only runtime, when the starter has lost access, or when the budget is spent.
  - **Outcome.** A reject fails the attempt with a `review.critic_rejected` Fleet event and is recorded in `fleet_critic_reviews`, never in `fleet_reviews`. Anything else waits for a person (`review.critic_escalated`). A person's decision made during the review stands (`superseded`).
  - **Journal.** Every review writes `improvement.critic` on the coordinator's journal with both digests and `decided_by: "critic"`.
  - **Failures.** Interrupted reviews and calls settle as unsure after 15 minutes; an interruption never rejects.
  - **Expiry.** Parked proposals on improvement runs that nobody decides expire 14 days after `review.requested` (`review.expired`). Other Fleet runs are untouched.
  - The Fleet run view shows each attempt's critic review.

Still missing:
- There is no producer of improvement proposals to create flagged runs.
- No evidence beyond the task title: test results join when verification runs before review.
- The ledgered model call has no test with a scripted model.
