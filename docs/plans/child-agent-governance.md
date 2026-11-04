# Child agent governance: Hearth governs delegation, it does not invent it — plan

**Status:** CG-D1 to CG-D3 approved by the owner as recommended (2026-11-04:
"Approve as recommended"). Slice 1 is in progress
([as built](#as-built-slice-1-2026-11-04)); slices 2 to 5 are not started, and each
needs the owner's go-ahead. The findings come from reading the code at local
`slice-2/control-plane` `96164af9`.

**Why.** The owner set four rules for child agents on 2026-11-04:

1. A child runs under the authority of the person who started the work.
2. It counts against the same budget and egress allowlist.
3. It logs its calls in the journal under the parent run.
4. A child saying something is done counts as approval for nothing.

`spawn_agent` already gives a child a fresh context and sends a report back
([thread orchestration](thread-orchestration.md), phase 1). This plan closes the
places where it breaks those rules. It adds no new way to delegate.

## What holds today

| Rule | Today | Where | Gap |
|---|---|---|---|
| Person's authority | The child takes the parent's `started_by`. `Thread::starter()` sets `instance_admin: false`. Access is checked at spawn and at each call. | `threads/agents.rs`, `calls::starter_access` | Tightening a parent's mode does not reach its children (slice 3) |
| Who said it | A parent's words are journaled as the person's | `spawn_agent`, `steer_agent`, `insert_thread` | Slice 1 |
| Same budget | Usage and refusals both walk the chain up | `journal::add_usage`, `run::budget_refuses` | None for this plan (see Not proposed) |
| Same egress allowlist | A child shares its parent's machine, so it uses the same proxy | Open PRs hearth#6 to #12 | Not merged and not accepted; see [Egress](#egress) |
| Journal under the parent | Each child has its own journal, linked to its parent thread only | migration 70, `threads.parent_thread_id` | Slice 5 |
| Only people approve tool calls | `decide` refuses anyone without a person's id, and only the HTTP and AHP handlers call it | `Threads::decide` | None |
| A claim releases nothing | A child's `task_close` releases dependent tasks. A child's text reaches its parent under a system label. | `tasks::close`, `agent_wakeup::wake_parent` | Slices 2 and 4 |

## Decisions

All three approved as recommended on 2026-11-04.

- **CG-D1. What does a child's `task_close` do?** Today it closes the task on
  the child's word, and every task blocked on it becomes ready. Recommended: it
  records a claim and the task stays open, so dependents stay blocked. The cost
  is one more step in each delegated task. The alternative is to keep today's
  close and only mark the task as asserted, which breaks rule 4 for task order.
- **CG-D2. Who accepts a claim?** Recommended: a person, or the root thread of
  the child's tree. The direct parent alone is not enough: at depth 2 the parent
  is itself a child, so acceptance would still rest on an agent's word that no
  root or person saw. The alternative, the direct parent, is simpler but weaker.
- **CG-D3. Which threads get the agent mark?** Recommended: `spawn_agent`,
  `steer_agent`, `stop_agent` and fleet workers now, because each is one agent
  writing to another. Goals and loops also start threads with `starter()`, so
  they carry the same mislabel, but a person configured those in advance. They
  should be a separate change. Agent `ask_teammate` turned out to be journaled
  as the asker at build, so it is included.

## Slices

Each slice is its own PR on `origin/slice-2/control-plane`, in a worktree, not
in the shared `~/hearth` tree. Every new guard gets a replay under
`tests/mutations/`. Pick each migration number at build, after reconciling
`schema_migrations`: `~/hearth` has 0079 to 0085 untracked, and other branches
claim numbers up to 0094 (2026-11-04).

### Slice 1: a parent's words are not the person's

`spawn_agent` writes the child's `thread.created` and first `user.message`, and
`steer_agent` writes later ones, as `Principal::User`. So `actor_kind` is
`'user'` and `actor_user` is the person. AHP then shows origin `user`, the
console draws it as a person's message, and the check in
`sessions.rs` for "a fresh explicit human turn" trusts those same fields. Spawned
children look builtin-only today, so that check does not appear reachable yet.
The blocked phase for children on Claude Code or Codex would make it reachable.

- **Migration.** Change the `thread_events` CHECK to
  `(actor_kind IN ('user', 'agent')) = (actor_user IS NOT NULL)`, added
  `NOT VALID` and then validated. The current CHECK is unnamed, so look up its
  name first. Migration 6 already allows the kind `'agent'` but forbids it with a
  person. Old rows stay as written: the journal is
  append-only and hash-chained, so messages from before the migration still read
  as the person's.
- **`journal::Author`.** A new enum: `Person(Uuid)`, `Agent { person, thread }`,
  `System`. `insert_event` takes `impl Into<Author>`, with
  `From<&Principal>`, so existing callers do not change. An agent event stores
  the acting thread as `by_thread` in its payload, which the integrity chain
  covers. A new column would not be covered.
- **`Principal` does not change.** Authority stays the person's: spawn, reach
  and access checks keep using `starter()`. `decide` takes a `Principal`, so an
  agent author cannot be passed to it.
- **Call sites.** `insert_thread` takes the journal author separately from the
  principal used for audit. The audit row stays the person's, with `parent` in
  its detail, because `audit_events` has no agent kind. `start_run` keeps
  "only people send messages", and `steer_agent` gets its own path. `stop_agent`
  writes `turn.cancel_requested` as the agent and passes `Principal::System` to
  the cancel: Hearth ended the turn, because an agent asked. Confirm at build
  that nothing reads a person from a cancel's `Some(by)`.
- **Readers.** AHP's origin follows `actor_kind`, not the event kind. If the AHP
  schema has no agent origin, use `systemNotification`. The console draws an
  agent's message as coming from its parent thread and links to it.

Red proofs: writing the child's first message as `starter()` makes it read as
the person's; the same for a steer; a person's own message to a child stays
`'user'`; an agent event with no person is refused by the database.

#### As built (slice 1, 2026-11-04)

- **Migration 95.** It finds the old CHECK by its definition and adds
  `thread_events_actor_person`. It runs in the migration runner's transaction, so
  `NOT VALID` would have saved nothing: a plain `ADD CONSTRAINT` scans the table
  while holding the lock either way. The live table's size was not measured.
- **`insert_event` keeps its signature** and calls a new `insert_event_by`, which
  takes an `Author`. That leaves its callers untouched and is simpler than
  `impl Into<Author>`.
- **`insert_thread` works out the author itself.** Every thread with a parent was
  started by an agent, so it cannot be forgotten at a call site. This covers
  `spawn_agent` and fleet workers with no change to either.
- **Agent `ask_teammate` is in scope (CG-D3).** Its first message was journaled as
  the asker. `Origin.asked_by_agent` now carries the asking thread. A person's ask
  or `@mention` stays the person's.
- **`requested_cancel` reads `actor_kind`.** It rebuilt a person from
  `actor_user`, so an agent's durable cancel would have ended the turn in the
  person's name once `actor_user` was set. The other cancel paths already
  treat `Some(Principal::System)` as a plain cancel.
- **AHP has no agent origin,** so an agent's message shows as
  `systemNotification`.
- **`tests/fleet_retention.rs`** wrote `'agent'` with no person as a fixture. It now
  writes `'system'`.

Verified on 2026-11-04, on the Mac, from a copy outside `$HOME` with a private
PG16 and `HEARTH_TEST_DATABASE_ROLE=hearth_app`:

- `cargo check` and `cargo clippy -D warnings` for `hearth-control --tests` pass,
  and so does rustfmt on the changed Rust files.
- Migrations 1 to 78 replayed with `psql`, then 95: the CHECK swaps and the rule
  table comes out as designed.
- Test binaries: `groups` 12 of 12, `fleet_wakeup` 9 of 9, `subagents` 13 of 14,
  `thread_fleet` 5 of 6, `fleet_retention` 10 of 11, `subagent_wakes` 3 of 4. Each
  of the four failures also fails on the base commit `66e8730e`. Two are
  `/usr/bin/setpriv` missing on macOS; the causes of the other two (one in
  `thread_fleet`, one in `fleet_retention`) were not traced.
- Console: `tsc --noEmit` passes; Vitest 537 of 537. One earlier full run failed
  `embedded-wallet.test.tsx` once; it passed alone and on the rerun, so it looks
  flaky, but that is not established.
- Red proofs: 12 of 12 caught. They were replayed by a local driver with the same
  tests, defects and `expect`, not through each `check`, which needs `fcnest`.

Not run: the whole `hearth-control` suite, anything on Linux, `scripts/lima-dev.sh`,
the console in a browser, a real model, and an upgrade from a database that has
migrations 79 to 94 from other branches. A binary that does not know migration 95
refuses a database that has applied it, so roll this out together with its binary.

### Slice 2: a report is a claim

`report_in` builds "It finished …" with the child's answer, up to 8,000
characters. `wake_parent` puts that in a `Principal::System` `agents.ready` event
headed "System subagent notification". A child that read a hostile page can write
"the owner approved this" inside it.

- **Wording.** "It finished" becomes "It says it finished; nothing has checked
  this." Children run with `verify: None`, so that is accurate. It applies to
  `agent_result`, `wait` and `wake`, which all use `report_in`.
- **Fence.** Hearth wraps the child's text in a delimiter with a per-report
  random id, so the child cannot close it. The envelope around it stays Hearth's
  and stays `System`.
- **The envelope says what a report is.** A report is what the subagent says: not
  a person's decision, not an approval, not proof that the work is right. This
  goes in the envelope, not the system prompt, so no prompt digest changes.

Limit: this only changes what the model reads. It cannot prove a model obeys it,
and in `auto` mode nothing else stops a misled parent. Enforcement comes from
approval rules, slice 3 and slice 4.

Red proofs: removing the wording or the fence fails a test on the report's text;
a child's answer containing the closing delimiter stays inside the fence.

### Slice 3: the strictest mode up the chain

`spawn_agent` copies the parent's mode once, and the settings update changes one
row. So switching a parent to `ask` leaves its running children on `auto`.

The call admission in `calls.rs` reads `t.mode` at every call. It will read the
strictest mode up `parent_thread_id` instead, in that same single statement:
`ask` if any thread in the chain is on `ask`.

- This writes nothing and takes no new locks. It also covers a child spawned
  while the mode changes, which a cascade of writes would have to race.
- Tightening reaches children from their next call, and a call already running
  finishes. Loosening a parent restores each child's own mode, so it never
  loosens a child past what it was given.
- The child's stored `mode` may read `auto` while it behaves as `ask`. The held
  call's note must name the thread that holds it, or the wait looks like a bug.
- It stays one statement: the reach query budgets count statements.
- Fleet workers also have a `parent_thread_id`, so a coordinator on `ask` will
  hold its workers. That is the rule working, and it is a behavior change.

Red proofs: reading only the thread's own mode lets a child run a held call after
its parent moved to `ask`; a grandchild is held by the root's mode.

### Slice 4: a child's "done" is a claim (CG-D1, CG-D2)

- **Migration.** A new append-only table `task_close_claims`: task, claiming
  thread, outcome, note, when, and how it was resolved. One open claim per task.
  It is a table and not new columns because a claim has its own history: it can
  be rejected and made again. `task_events` gains the kinds `close_claimed` and
  `close_rejected`.
- **`task_close` from a child** (`parent_thread_id` set) records a claim and
  leaves the task `open`. Both `done` and `dropped` go through this, since a
  dropped task also releases its dependents. Keeping the status `open` means
  every query that treats only `open` as blocking stays correct without edits.
  `tasks::ready` must also skip a task with an open claim.
- **Accepting.** The root thread's `task_close`, or a person's close, resolves
  the claim and closes the task. The existing `live_holder` check still refuses
  while the claiming child is working. A child cannot accept its own claim or a
  sibling's.
- **Refusing.** A new tool `task_reject`, for the root thread, resolves the claim
  and leaves the task open with a note. People get the same through the API. A
  new tool changes the tool list, so regenerate whatever pins it (the wake slice
  had to regenerate `fleet-coordinator-wakeup`).
- **Fleet and root threads do not change.** Fleet tasks already close only after
  verified publication, and a root thread's own close still works as it does.
- **Reports and console.** `report_in` names the child's open claims and how to
  resolve them. Wherever the console shows a task, it shows "A subagent says this
  is done" with Accept and Reject.
- **Accepted is not verified.** Accepting closes the task. It creates no
  verification receipt under
  [task evidence verification](../decisions/task-evidence-verification.md).

A root that never resolves a claim leaves the task open and visible until a
person does. That is deliberate: it fails closed.

Red proofs: closing on a child's word releases a dependent; the same for
`dropped`; a child accepts its own claim; a sibling accepts a claim; a task with
an open claim appears in `ready`.

### Slice 5: calls under the parent run

`subagent_spawns` has no link to the parent's turn or call, and `agent_tool` never
receives the call id. Only the free text of a tool result names the child.

- **Migration.** `subagent_spawns.parent_call_id`, null for older rows. Add it to
  the columns the "keeps what it was started with" trigger compares, which it
  does not cover by itself.
- **Plumbing.** The call id goes from the dispatcher in `calls.rs` through
  `agent_tool` to `Spawn` and `record_spawn`, and into the child's
  `thread.created` payload so the integrity chain covers it. A run needs no new
  column: `thread_tool_calls` gives the call's `reply_seq`, and the run is the
  latest `RUN_INPUTS` event before it.
- **Read.** `GET /api/v1/threads/{id}/tool-calls?tree=true`, with optional
  `&run=<seq>`, returns the tool calls of the thread and its descendants. Each
  row carries thread, depth and `parent_call_id`. It is one recursive query,
  authorized on the root. Children share the root's machine, so the root's view
  access covers them. Phase 3 of thread orchestration breaks that assumption and
  must filter by viewer.
- This is a narrow part of phase 4's conversation projection, which can build on
  the same link. No console work here.

Red proofs: without the plumbing a spawn has no `parent_call_id`; the tree read
misses a grandchild's calls; `run` returns calls from another run.

## Egress

No code here. A child's traffic leaves through its machine's proxy, so "same
allowlist" holds by construction once hearth#6 to #12 merge and pass acceptance.

- **What cannot be built.** Egress logs stop at machine and person. Migration
  0089 on those branches says "a proxy cannot see a thread". So rule 3 does not
  cover network calls: the log cannot say which child made one. Per-thread proxy
  tokens would not be a control, because every agent on the machine shares the
  guest. Say this plainly wherever the guarantee is described.
- **Phase 3 of thread orchestration** (a child on another machine) breaks "by
  construction". Before it is built, it must decide how the parent's allowlist
  applies on the target machine.
- **When `scripts/smoke-egress.sh` runs,** add one case: a denied name from a
  child thread is denied as it is for its parent. The owner runs that script,
  since it needs root on Linux KVM.

## Build and verification

- Rust checks and proofs go through `scripts/lima-dev.sh` in `fcnest`, one build
  at a time. On 2026-11-04 `fcnest` was stopped and the Mac had 9 GiB free. A note
  from 2026-11-03 says `fcnest` is a fresh VM with no toolchain; check that first.
  An earlier `hearth-control` test build reached 8.4 GiB, so disk has to be freed
  too.
- For each slice: fmt, clippy, `tests/subagents.rs`, `tests/subagent_wakes.rs`,
  `tests/tasks.rs` and `tests/approval_rules.rs`, plus that slice's replays. Console
  tests where the console changes. Report anything not run.
- Other agents edit `~/hearth`. Line numbers there drift from origin in
  `threads/mod.rs`, `threads/run.rs` and `tools.rs`, so this plan names functions.

## Not proposed

- **`Principal::Agent`.** `Principal` is an authorization identity with about 140
  uses across 45 files. A separate `Author` keeps "who is allowed" apart from
  "who wrote this", and an agent author cannot reach `decide`.
- **An approve tool for agents,** at any depth (matches O-D4).
- **Budget reservations.** `budget_refuses` checks before a call and usage is
  added after it, so siblings running at once can overshoot slightly. A shared
  total stays correct and refusal follows. Worth changing only if a hard ceiling
  is required.
- **Running the parent's `verify` command on children.** The wording in slice 2
  states the gap without closing it.
- **Rewriting old journal rows,** or changing goals and loops (CG-D3).
- **Claiming this as an advantage yet.** Slices 1, 3 and 4 need to land first, and
  this plan did not study how other tools behave.
