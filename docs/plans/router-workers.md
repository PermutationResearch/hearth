# Router and Workers: dispatch, triggers, a watchdog, and recall

**Status:** design, 2026-11-02. Sequence 4, after guest egress, permanent
hosting and the MCP card. Nothing here is built. The pattern is borrowed, not
depended on: the source design calls itself a prototype, so every claim below
is Hearth's own.

## What the comparison gets right about Hearth

| Their section | Hearth today | Note |
|---|---|---|
| Compute, state and environments are separate | The agent loop runs in the control plane, the journal is Postgres, the bytes are ZFS, and each environment is a Firecracker VM | True, and it is why a Worker can be a thread rather than a process |
| Credentials the model never sees | Guests hold no provider key; the control plane calls the provider | **Half true.** The keyless gateway that would let a *guest* call a model without a key is C07 and not wired. Sell "the guest holds no key"; do not yet sell "any guest can reach a model without one" |
| Full-duplex `start()` / `stop()` | Tools are journaled calls, and detached calls outlive the turn | True |

## What already exists, so this is an extension

| Piece | What it gives | Where |
|---|---|---|
| GitHub webhook receiver | HMAC over the raw body, repository ID and label matched, 256 KiB bound, delivery-ID dedupe, "uncertain start is not replayed", external content marked untrusted, forces `ask` mode | `github_issue_trigger.rs`, `github_issue_event.rs`, `docs/operations/github-issue-trigger.md` (in flight, uncommitted) |
| Teammate dispatch | An ask queues in a teammate's inbox; the teammate's own machine and its person's authorization apply | `threads/teammates.rs` |
| Journal | Every turn, call, approval and trigger is already an append-only row | `thread_events` |
| Routines | Scheduled sessions already run without a person present | `threads/routines.rs` |
| Drafts | A message can be composed and left unsent | the composer's draft path |

So a Router, a subscription and a watchdog are mostly *new rows and one tool*,
not a new subsystem. The one thing that is genuinely new is a thread that has
no shell.

## Decisions

| ID | Decision | Why |
|---|---|---|
| RW-1 | **A Router is an ordinary thread with a restricted tool set** — no `bash`, `edit_file`, desktop or LSP; dispatch and recall only — on its own small machine, marked `kind = 'router'` (one column) | `threads.machine_id` is `NOT NULL` and every command, workdir and access check reads it. A nullable machine would touch all of them; a dedicated VM reuses the journal, approvals and isolation unchanged for about $2.40 a month |
| RW-2 | **Workers are existing threads**, one per task, each on its own machine, reporting to the Router through the existing teammate ask; a Worker never talks to the person directly | Reuses dispatch, inboxes, budgets and recovery; the Router is the only voice |
| RW-3 | **Triggers are rows, and code decides before a model does.** A delivery becomes a `trigger.received` row; cheap rules (repository, label, path, author, CI state) decide whether it is a candidate; only candidates create work | The current webhook already refuses non-matching deliveries without a model call; keep that as the floor |
| RW-4 | **Subscriptions are rows on `thread_events`.** A Worker subscribes to a source (`github:repo#pr`), and matching later events are appended to its thread as messages; no second event store | `thread_events` is already the single source of truth, and the trigger receiver already writes into it |
| RW-5 | **The Watchdog checks progress, not liveness.** Cheap journal queries first (no terminal event, no tool call for N minutes, repeated identical call, budget nearly spent); only then one bounded model turn, and every intervention is a journal event | A liveness check is free but useless; a model check is useful but costs. Do the cheap one every minute, the model one rarely |
| RW-6 | **Chain of Recall is a tool over the journal**, not a store: the prompt carries IDs and one-line summaries, and `recall` fetches one by ID within the thread's authorization | Keeps the "rebuildable index" property and adds no second source of truth |
| RW-7 | **Act-ahead produces drafts only.** The agent may notice a bug and prepare a branch, a patch and a message; it never pushes, comments, opens a PR or sends mail | The drafts-only rule already exists; this makes it explicit for triggers |
| RW-8 | **A user's own machine joins by the same doors as everything else**: scoped, short-lived certificates and the team's approval rules. No trusted cloud default | The borrowed "bring your own machine" daemon is the one part with a different trust model; do not copy it |

## Slices

**4a — Router.** `kind = 'router'` on a thread; a tool-set filter that removes
every machine shell from it; `dispatch { task, recipe? }` that creates a Worker
thread on its own machine and returns its ID; the Router's reply is the only
thing the person sees, and it links each Worker's thread. Acceptance: the
Router refuses a `bash` call as unknown; a dispatched Worker runs to completion
and the Router reports its outcome and journal link.

**4b — PR comment trigger.** Extend the existing receiver to
`issue_comment` and `pull_request_review_comment` on the configured repository,
keeping HMAC, dedupe, size bounds, `ask` mode and untrusted-content wording.
Rules: only comments on subscribed PRs, only from authors with write access or
team members, never a comment the bot itself posted (loop guard). Acceptance:
a comment on a subscribed PR wakes the subscribed Worker once; two deliveries
with the same ID produce one; a comment from a non-member is recorded and
ignored with a journal row.

**4c — Subscriptions.** `subscriptions(thread_id, source, created_at,
revoked_at)`; `subscribe`/`unsubscribe` tools; delivery appends a
`trigger.delivered` event and a message to the Worker. Acceptance: a Worker
subscribed to a PR receives exactly one message per matching event, with the
event ID, and unsubscribing stops it; restart mid-delivery does not duplicate.

**4d — Watchdog.** A routine (existing scheduler) per team that runs the cheap
queries, and only on a hit opens one bounded model turn with the stalled
Worker's last few journal rows as context. Interventions: `watchdog.nudged`,
`watchdog.cancelled`, `watchdog.escalated` (to a person). Acceptance: a Worker
that stops emitting events is nudged once and not again; a Worker that is
merely slow is not touched; every intervention is visible on the thread.

**4e — Recall.** `recall { id }` over the journal, bounded and
authorization-checked; the Router and Workers get IDs plus summaries in their
prompt. Acceptance: a recalled event is byte-identical to the journal row the
ID names; an ID from another team's thread is refused; a recall never writes.

## Acceptance for the whole slice

- A GitHub PR comment reaches a Worker without a person touching Hearth, and
  the Router posts nothing anywhere: its output is a draft and a console link.
- Every hop — delivery, rule decision, dispatch, Worker start, each tool call,
  watchdog intervention — is one journal row with the actor that caused it.
- A Worker that dies leaves its thread `failed` with a terminal event, and the
  Router says so; nothing is retried automatically.
- The Router cannot run a shell: `bash` is not in its tool set and the refusal
  is journaled like any unknown tool.
- Turning the trigger off (`[github_issue_trigger]` absent) leaves no listener,
  no subscription delivery and no new rows.

## Not in scope

Autonomous pushes, comments, PRs or email (RW-7); a generic webhook registry —
the operator-configured, per-source pattern stays; a second event store; a
cloud-trusted "bring your own machine" daemon; multi-agent negotiation between
Workers (they report up, never across); and any model call inside the trigger
path before the cheap rules pass.

## Costs and risks

- **Token burn.** Triggers are free until a rule matches; the first version
  should ship with the rules hard-coded and visible in the operator page, so a
  noisy repository cannot spend a team's budget.
- **The Router is a single point.** It is a thread like any other, so lease and
  recovery apply; but a person's whole view of their Workers depends on it, so
  its failure must be loud (a `router.stalled` event) rather than silent.
- **Prompt injection from external content.** The issue trigger already passes
  only a URL and says the content is untrusted; PR comments are the same class
  and need the same wording, plus the RW-7 rule that nothing external can cause
  an outbound write.
- **The borrowed design is a prototype.** Borrow the shapes (router/worker,
  trigger rows, watchdog, recall by ID); do not inherit its deployment, its
  daemon, or its assumptions about who owns the machine.
