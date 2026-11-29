# Subagent safety: reconcile child attribution and worktree landing with the identity model

**Status:** design record, 2026-11-06. The identity boundary and decisions D1–D3
are the owner's recommendations, **not approval to implement**; no work has
started against them. Read from source on `96164af` (HEAD), branch
`feat/child-agent-attribution` (`63960110`), branch `feat/land-worktree`
(`45579926`). This is the reconciliation the [agent workflow](agent-workflow.md)
plan asks for before its slices 2–6; it adds no scope of its own.

**Why now.** The owner's priority is safe subagents and reliable handoffs before
multi-model boards or distributed builds, with the credential and gateway
boundaries first. Two branches already implement half of that, on different
bases. This note fixes the identity model they must both satisfy, states which
safeguards HEAD already meets, and gives each safeguard a proof.

## What a child already gets on HEAD

A subagent is a full thread on the same machine, started by a tool call
(`tools.rs:869`):

| Property | Where | Reading |
|---|---|---|
| Same person, same team, same machine | `threads/agents.rs:370-395` | `started_by`, `team`, `machine: parent.machine_id` |
| Depth capped at 2 | `agents.rs:16`, `:320` | `MAX_DEPTH`, refused with "nest at most 2 levels deep" |
| At most 4 running | `agents.rs:18`, `:336` | `MAX_RUNNING`, refused with a wait hint |
| Spends the parent's budget | `agents.rs:381` | `token_budget: None`, so no budget row of its own — necessary, **not proof of enforcement** (S1) |
| Inherits mode and model | `agents.rs:377-378` | `mode`, `model: parent.model` |
| Cancellable | `agents.rs:243`, `:254`, `:642` | `turn.cancel_requested` journaled, then `run.cancel` |
| In a worktree only on request | `agents.rs:348` | `args["worktree"] == true`, branch `hearth/agent-<key>` |

**Egress.** There is no per-thread egress policy in `crates/hearth-control`:
`grep -rn egress src/threads src/tools.rs` is empty. The boundary is the machine
(host network rules plus `hearth-egress`), and a child runs on the parent's
machine. That makes a *different* egress policy impossible today; it does **not**
show that a child is subject to the parent's restriction, because there is no
restriction to inherit yet and no test that a child's traffic is held to the
machine's rules (S8). If per-thread egress lands, spawn must carry it explicitly
and the test must still pass.

## The identity model and its gaps

`Principal` has three shapes: `User { id, instance_admin }`, `LocalAdmin`,
`System` (`principal.rs:9-13`). The journal stores an actor as `user` or `system`
only (`threads/journal.rs:80-82`, columns `actor_kind, actor_user`).

So today a child's tool calls are journaled as the **person**, indistinguishable
from the parent's. Attribution, not authority, is what is missing; a child has no
way to be a principal, which is the property worth keeping. The attribution
branch (`63960110`) adds `Author::Agent` plus `migrations/0095_agent_journal_author.sql`
and the console rendering.

**Recommended boundary** (owner's words, 2026-11-06; this is a design boundary,
not approval to implement). Agent identity is a *journal dimension*, and
`Principal` stays three-valued — but attribution alone cannot enforce a
human-only action. Both halves are required:

1. **Attribution.** An event records which agent acted: `actor_kind='agent'`
   plus the agent's thread id, beside the person's `actor_user`. This says who
   acted; it grants nothing.
2. **An authenticated execution context.** A person-only action (approval,
   landing, changing mode or budget) must be decided from a context the agent
   cannot construct. An agent id supplied by the caller in a request body, a
   header, or tool arguments is not sufficient — it is exactly the field an
   agent can set. The decision point must distinguish agent-originated requests
   from person-originated ones server-side, and refuse the agent-originated kind
   outright, whatever the journal says about attribution.
   D1 below fixes its shape: a short-lived capability the gateway issues over an
   isolated transport, verified with its revocation at decision time.

**Same-UID credential exposure is unresolved, and D1 requires that it be closed.**
Threads, routines and teammates run as their person, in that person's home
(`slice-3-keyless-models.md`), so any credential reachable in that home is
reachable to every agent in every thread of that person, children included. D1
says human credentials must stay inaccessible to the agent and the capability is
the only route to a person-only action; how that isolation is implemented is
still open (below). Until it is verified, journal attribution does not mitigate
this, and no design in this note should be read as doing so.

**Existing person rules are person-level, not agent-level.** R2 in the same
plan ("only the starter, still an editor, may message, approve/deny or change
mode/budget") restricts *which person*; it does not stop an agent acting as that
person from approving. That is the gap the authenticated context above closes.

## What each branch must change before it lands

### `feat/child-agent-attribution` (`63960110`)

1. Rebase onto HEAD; it touches `journal.rs` where HEAD also changed.
2. Journal `(actor_kind='agent', author_agent=<thread id>)` beside the person's
   `actor_user`, keeping `Principal` unchanged. Its test proves an agent's tool
   call renders as the agent while the *permission* decision still comes from the
   person's principal.
3. Renumber `0095` after `0085_model_first_delta` is reconciled: three migrations
   on the critic branch already carry provisional numbers, which
   `scripts/migration_number_guard.py` now refuses when they are registered.
4. Console: the `ThreadView` change travels with it; keep the fallback for old
   events that have no agent author.

### `feat/land-worktree` (`45579926`)

1. It is **575 files and ~39k insertions** past HEAD (it contains PR #13). Rebase
   it onto PR #13 rather than HEAD, then re-run its 11 tests.
2. Approval binds `(child commit sha, target base sha, attempt epoch)` and is
   decided from a person context; `Principal::System` and any worker principal
   are refused (the fleet gate in `fleet-landing-review.md` §3 shares the rule).
   Both hashes are revalidated immediately before landing: if either moved, the
   approval is stale and the landing is refused, with the person asked again.
   Only the committed child revision lands — never its mutable working tree.
3. A child's report is not an approval: `agent_result` output must never satisfy
   the landing gate, and the landing row must not be creatable by an agent tool.
4. Recovery: a crash between publish and merge must leave exactly one merge. The
   branch already has a lost-reply test (`5d4c1aba`); the invariant is that a
   retry is idempotent per `(attempt, commit, base)` — the same shape
   `fleet_reviews` uses with `UNIQUE (attempt_id, epoch)` and `ON CONFLICT DO
   NOTHING`, so a replayed decision or landing changes nothing.

## Safeguards, each with its proof

| # | Safeguard | Proof (green) | Red proof (must fail) |
|---|---|---|---|
| S1 | Budget is shared **in behaviour** | a child that spends past the parent's remaining budget is refused, and the parent's counter moves by the child's spend | give the child its own `token_budget` → the spend test fails |
| S1b | No extra authority | spawn refuses a foreign team or a different machine | let a child name its own team or machine → refusal test fails |
| S2 | Depth and concurrency | `cargo test --test subagents` (depth 2, four running) | raise `MAX_DEPTH` without the test → failure |
| S3 | Attribution | journal shows `agent` for a child's call, `user` for the parent's | map agent to `user` → attribution test fails |
| S4 | Isolation | two children with `worktree` get distinct dirs and branches; a child cannot write outside its root | reuse the worktree key → isolation test fails |
| S5 | Cancellation | cancelling the parent journals `turn.cancel_requested` and stops the child | drop `run.cancel` → cancellation test fails |
| S6 | Recovery, with a recorded outcome | a restart between publish and merge merges once; a repeated landing request returns the **recorded outcome** (the stored decision and receipt, unchanged) and lands nothing | delete the idempotency key → double merge; drop the stored outcome → the replay re-runs the landing |
| S7 | Human-only landing (D1, D3) | the **starter**, with current target-write permission, presents an unrevoked gateway capability bound to `(person, agent, thread, run, lease, audience, actions, child commit, target base)`; both hashes revalidated immediately before landing; a revocation that commits before the decision refuses it; the decision and revocation paths are synchronized through the decision's commit (a lock or sequencer held until it commits), proven by a concurrency test that races the two; a repeated request returns the recorded outcome | (a) another editor approves → refused; (b) an agent capability is presented → refused; (c) the capability is revoked before the decision commits → refused; (d) revocation is checked only against the TTL → the revoked-capability case passes when it must not; (e) only a serializable read orders them → the race test commits a decision after a revocation; (f) the base moved → stale, refused; (g) the replay lands again → the recorded-outcome test fails |
| S8 | Egress restriction | with egress off, a child's outbound call fails exactly as the parent's does | give a child its own unrestricted path → egress test fails |
| S9 | Human credentials unreachable | an agent cannot read the person's credential store, and the capability is the only path to a person-only action | expose the credential (file, env or keychain) to a child → the test fails |

S1b, S2 and S5 need no database; S1, S3, S4, S6, S7, S8 and S9 do. On this tree
only the fleet landing gate's two red proofs have been run (2026-11-06, Postgres
16.15 in `fcnest`); every other row here is still a proposal, not evidence. S7,
S8 and S9 are blocked by D2: they describe behaviour that cannot be enabled until
the gateway boundary exists.

## Order

1. **Attribution and deny-by-default scaffolding.** `feat/child-agent-attribution`
   on HEAD with S3 and S1/S1b; approval-capable routes exist but are disabled by a
   switch that refuses them (D2). This may land without a "safe subagents" claim.
2. **Credential isolation and the gateway boundary.** S8 and S9, behaviourally
   verified. This is the gate for everything below (D2).
3. **Landing.** `feat/land-worktree` on PR #13 with S7 under D3, plus S6 for the
   idempotent retry, only after step 2.
   Proofs first: the route is enabled by a separate change that names the passing
   evidence for this tree (D2), never together with the code it guards.
4. **The remaining behavioural proofs** on the merged tree: S1 (budget), S2
   (depth/pool), S4 (isolation), S5 (cancellation).
5. Only then the plan's slices 2–6: phone approvals, team board, session capture,
   handoff, cross-vendor review — and only then may anything say "safe
   subagents", which is a claim S1–S9 have to earn, not a label.

## Prior formal work

`feat/approval-flow-spec` carries `docs/formal/ApprovalFlow.tla`, its three
configs, `scripts/tlc.sh` and model red proofs under
`tests/mutations/approval-flow-*`. Its README scopes it to admission, a person's
decision, running, the journal and restarts, and states what it does not cover:
who may decide (authz), provider native sessions, the purchase broker, guest
egress, the critic, budgets, verify, subagents and fleet workers. It therefore
says nothing about the landing gate or the safeguards here; a landing model would
start from that boundary rather than duplicate it. The model is absent from
`96164af` — it lives on that branch, not in this tree.
Extend it only where it can express the capability check and its revocation, and
never as evidence of subagent safety: S1–S9 are that evidence.

## Decisions

Recommended by the owner, 2026-11-06. These are design decisions, not approval to
implement, and none of them is in the tree. They settle the earlier questions:
`agent` is a journal actor dimension and `Principal` stays three-valued; a child's
committed branch is what lands, never its working tree.

### D1 — A capability, not a principal, for person-only actions

Person-only actions are authorized by a **gateway-issued, short-lived capability**
carried over an isolated transport. The capability binds the person, the agent,
the thread, the run, the lease, the audience and the permitted actions. The server
verifies it and checks **current revocation** at decision time, not only at issue.

- An agent's capability never authorizes a human-only decision.
- Human credentials stay inaccessible to the agent: the capability is the only
  path to a person-only action, so attribution cannot be used to reach one.
- The journal records the agent for attribution (S3) and the capability for
  authorization (S7); neither substitutes for the other.
- **Revocation is ordered against authorization through the decision's commit,
  not by a read.** Both are rows, but a snapshot or serializable read does **not**
  give the rule: it can serialize the decision *before* a revocation that commits
  concurrently, and both commit as though the revocation came later. The
  implementation must serialize the two paths explicitly and hold that
  serialization until the decision commits — for example a lock on the
  capability's row (or a per-capability sequencer) taken before the check and
  released only after the decision's commit — so no revocation can commit in
  between. A revocation that commits first refuses the decision; the TTL is an
  additional bound on the capability's life, never a replacement for this check.
  A concurrency test must prove the boundary at that seam, not merely a
  single-threaded read.

### D2 — What may land before the boundary exists

Attribution and deny-by-default scaffolding may land first. Nothing may claim
"safe subagents" until credential isolation and the gateway boundary are
implemented **and behaviourally verified**. Approval-capable flows stay disabled
until then: a deny-by-default switch exists and refuses them, rather than trusting
that no caller reaches them.

**Proofs precede enablement.** A route ships disabled. Enabling it is a separate
change that names the passing proofs for that source identity (the commit, and
the files that carry the guard); it is not part of the change that writes the
route. If the proofs are re-run on another tree, the evidence is renewed before
enablement stands, and a failing proof disables the route again. A route never
runs enabled-and-unproven "while the tests are written".

### D3 — Who may approve a landing

**The thread's starter, and only with current target-write permission.** Other
editors cannot substitute. Delegation of that right is out of scope until an
explicit, bounded policy exists; D1's capability is how such a policy would be
carried if it ever is.

## Still open

Implementation choices, not policy:

- **The isolated transport and its verification.** Which channel carries the
  capability (control-plane session, per-thread credential, Agent Host Protocol),
  and what its audience field names.
- **The mechanism that orders revocation against a decision, through the
  decision's commit.** A row lock held to commit, a per-capability sequencer, or
  a single-writer decision path — the choice is open. A snapshot or serializable
  read is **not** one of the candidates: it can order the decision before a
  concurrently committed revocation. Whatever the mechanism, a concurrency test
  must race a revocation against a decision and show that no decision commits
  after a revocation that committed first. Only the capability's **TTL** is a
  number still to choose, and it bounds the capability's life, never the
  revocation check.
- **What ApprovalFlow may be extended to say.** The model covers admission, a
  person's decision, running, the journal and restarts; authz is explicitly out of
  scope. Extend it only where it can express the capability check and its
  revocation, and never as evidence of subagent safety — S1–S9 are the evidence
  for that.
