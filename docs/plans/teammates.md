# Teammates: named agents with their own machine, memory and inbox — plan

**Current boundary change (2026-11-04):** New teammate prompts no longer automatically include prior thread titles or answers, including the source thread of a mention. The ask message remains explicit. Existing thread snapshots are not rewritten. Historical design and verification below describe the earlier behavior. In the temporary Linux build VM, the teammate and group suites passed (15 and 10 tests); restoring each removed automatic context path made its targeted regression fail.

Status: **written and built 2026-10-17, at your request ("write that plan and implement it"). All four pieces are done; phase 2 (mentions, agents asking teammates, notifications) done the same day.** It follows the Threads slice ([slice-threads.md](slice-threads.md), pieces 0–8) and refines the "Bots" row of the console table in [DESIGN.md](../DESIGN.md).

Evidence (2026-10-17):
- **Migration 0012:** `teammates`, `teammate_asks`, the thread columns (`teammate_id`, `teammate_ask_id`, `preamble`) and `routines.teammate_id`.
  - A teammate keeps its handle and home, and a removed one stays removed.
  - An ask moves only along its state machine.
  - Nothing is deleted.
- **`threads/teammates.rs`:**
  - create, list (only teammates on machines you can see), show, change and remove;
  - asks, with cancel;
  - the dispatcher: locks the teammate, claims the oldest ask as `starting`, and starts it through the same `create` as the asker. An ask whose asker lost access fails, and the next one goes. A start cut off by a restart goes back in the queue.
  - the preamble, built from Hearth's records.
- **Thread creation** takes an origin (a routine firing, a teammate's ask) and snapshots the preamble into the system prompt and the profile digest. Routines name a teammate on their machine, skip while it is busy, and pause if it was removed.
- **Busy** covers a teammate thread that is running or waiting, an ask being started, and a routine firing for it being started.
- **HTTP and CLI:** as listed below; the authorization table now has 35 columns.
- **Console:**
  - a Teammates page (status, current thread, waiting count, New teammate on a free machine you edit);
  - a teammate's page (Ask, Inbox with Cancel, Did not start, Recent work, Brief and defaults, Edit…, Remove…);
  - "Work for @…" on its threads, with what it was told folded;
  - its threads marked in the machine's list;
  - the routine form's "As @…'s work".
- **Tests:**
  - 8 Rust tests against Postgres and the scripted model (one teammate per machine and unique handles, who sees and changes what, the queue, memory and attribution, failed asks, cancel and removal, routines, restart, the memory's limits);
  - 6 console tests.
- **Red proofs:** 22 of 22 Rust and migration guards, and 7 of 7 console guards.
- **`scripts/smoke-teammates.sh` on a real Firecracker machine: 26 of 26 checks, plus Playwright 3 of 3 at phone and desktop widths.**
  - @scribe (mode `ask`) on acme/dev: alice's ask started at once and waited for her approval. Bob's ask waited in the inbox, and the dispatcher started it once hers finished.
  - Bob's thread acted as bob and was told `"note first" (idle): noted first`. Both notes landed on the machine in order.
  - The browser listed the teammate and its work, asked for work, and opened the thread, which said whose work it was.
  - A routine fired as its work, with its brief. After removal, the list was empty and the 4 threads kept their attribution.
  - `teammate.create`, `.ask` and `.remove` were audited; the ledger matched the requests.
  - The first run failed two checks because of a script bug (a wait that read the database once); the control plane's log showed both had happened. Fixed, and the re-run passed.
  - Screenshots: `~/hearth-console-e2e/teammates-2026-10-17` on the Mac.
- **Workspace:** 550 passed, 0 failed (69 suites, `--no-fail-fast`, `-j 2`); fmt and `clippy -D warnings` clean; 64 console tests.
- **`smoke-routines.sh` re-run:** 26 of 26 plus 3 of 3. One earlier failure was the routines spec expecting "next in …" when the next time read "next tomorrow". It depended on the time of day, and the spec now accepts either.

## Goal

A team can keep long-lived agents, not just start threads. A teammate has:
- a handle (`@reviewer`) and a name;
- its own machine, which is its home;
- a standing brief;
- a memory that outlasts any one context window;
- an inbox: people hand it work, and it takes the work one item at a time.

Routines can be a teammate's work too. Done means:
1. Create `@reviewer` with a home machine and a brief, from the CLI or the console.
2. Ask it two things in a row. The first starts at once; the second waits in its inbox, and starts on its own when the first is done.
3. The second thread's agent is told the brief and what the first one concluded, without anyone pasting it.
4. A routine that names the teammate fires as its work, and skips while the teammate is busy.
5. Everything is visible on a Teammates page: what each teammate is doing, what waits, and what it did.
6. Every rule below has a test, and every new guard a red proof. A smoke test does all of this on a real Firecracker machine.

## Decisions

**R2/R3 refinement (2026-10-18):** only a thread's starter may steer it; other authorized editors may read/cancel. Setting, clearing or revalidating shared `verify` requires owner-equivalent machine authority. Definition changes and their successful audits commit together under the teammate row lock. Stop old control-plane processes before migration `0017_verify_review`: it quarantines old shared commands and saved teammate-thread commands without rewriting history. An owner explicitly saves a reviewed teammate command; copied routine commands need explicit runner acceptance; old flagged threads require a new thread. The historical smoke evidence above predates these rules. Updated real-stack proof remains blocked; see [the retained gate](slice-3-keyless-models.md).

**TM-D1. A teammate never holds authority of its own.** Every thread it runs acts as a person:
- the one who asked;
- for a routine, the person the routine runs as (T-D16).

That person's access to the home machine is checked as for any thread: at the start, and again per call (T-D4). Approvals, budgets and certificates are unchanged.
- **Rejected:** a teammate as its own principal with its own grants. It would mint authority no person holds, add a principal kind to `authorize()`, audit and SSH, and blur who is accountable for an outside call.
- **Revisit** when the forge broker (slice 5) needs a bot account for pull requests. That is a credential question, and it can stay one.

**TM-D2. One home machine, one teammate.** A machine is home to at most one teammate (a unique row).
- The teammate's disk, repositories and running services are where it left them. That is the durable place.
- People and other threads can still use the machine; it stays an ordinary team machine with its grants.
- Removing the teammate leaves the machine alone.

**TM-D3. The definition is a stored spawn payload plus a brief** (T-D13):
- the payload: model, mode, working directory, `verify`, and a token budget per thread;
- the brief: a short standing text about the teammate's job, at most 4,000 characters.

The brief goes in the thread's system prompt, after Hearth's fixed text. It is snapshotted when the thread starts, so a running thread keeps a byte-stable cached prefix, and the thread's profile digest covers it. There is no rules language and no tool allowlist; the project's `AGENTS.md` still speaks for the project.

**TM-D4. Memory is data Hearth already keeps, rendered deterministically.** When a teammate thread starts, its system prompt gets a short "where you left off" section, snapshotted with the brief:
- its last five threads: title, state, and the first 400 characters of the final answer;
- the open tasks on its home machine's graph (T-D11), at most 20.

No model writes this summary, so it cannot drift. The agent reads more with its task tools, the repository and `zoom` inside its own thread.

**TM-D5. The inbox is a queue, worked one item at a time.** An ask is a message (and optionally a title) from a person.
- **Starting:** an ask starts a thread at once when the teammate is free. Otherwise it waits, oldest first.
- **Busy** means one of the teammate's threads is running, or waiting for an approval or a budget.
- **Dispatch** happens when an ask arrives, and on the control plane's routine tick (default every 15 s), which picks up the next ask after a thread finishes.
- **Lifecycle:** an ask is `queued`, then `started` (with its thread), `cancelled` (by a person, while queued) or `failed` (it could not start: the asker lost access, or the machine is gone). A start cut off by a restart goes back in the queue.
- **Why one at a time:** a teammate is one worker on one machine. Parallel work inside a thread uses subagents and worktrees (T-D7).

**TM-D6. Routines can name a teammate.** The routine must live on the teammate's home machine. The routine keeps its own payload, whose defaults come from the teammate. Its firings get the teammate's brief and memory, and are skipped while the teammate is busy, as T-D16 skips a busy routine.
- Routines skip and asks wait, because a routine's time passes and a person's ask does not.
- A firing whose teammate was removed pauses the routine with that reason.

**TM-D7. Calm surface.**
- A Teammates page per team. Each teammate shows its handle, name, home, and its status: idle, working on a thread, or waiting for an approval. It also shows how many asks wait.
- A teammate's page shows the brief and defaults, an Ask box, the inbox with Cancel, and recent work linked to its threads.
- A teammate's thread says whose work it is and who asked. Its system prompt (brief and memory) is shown folded.

## Phase 2: mentions, agents asking teammates, notifications

Asked for on 2026-10-17 ("build this: @handle mentions inside thread messages, a tool for agents to ask a teammate (groups of agents), and notifications"). Same rule as TM-D1: nothing here acts with authority of its own.

**TM-D8. A person's `@handle` in a thread message hands that teammate an ask.**
- **What counts:**
  - Only messages people send to an existing thread; an agent's reply never triggers work.
  - Only handles of the team's live teammates, written as a word (`@reviewer`, not `bob@reviewer` or `` `@reviewer` ``); code spans and blocks are skipped.
  - Each teammate is asked once per message.
- **Addressed or mentioned:**
  - A message that **starts with** handles is addressed to them. It is recorded in the thread (`user.note`), and the thread's own agent does not run a turn for it.
  - A handle elsewhere in the message hands an ask *and* the message goes to the thread's agent as usual.
- **The ask** is the person's message, asked by them (TM-D1: they need editor on the teammate's home). It carries the thread it came from, and the teammate's thread is told that thread's title and latest answer.
- **The source thread records** each mention: `mention.sent` (the ask, and its thread once started) or `mention.refused` (why, for example "not an editor on its machine"). The person sees the outcome where they wrote.

**TM-D9. Agents ask teammates through a tool: `ask_teammate` and `teammate_result` (groups of agents).**
- `ask_teammate {handle, message}` hands an ask from the thread, as the thread's starter, and waits up to 10 minutes for the teammate's answer, as `spawn_agent` waits. `teammate_result {ask, wait_secs}` reads it later.
- **Outside class (T-D4):** the work happens on another machine, so in either mode a person allows each ask.
- **No deadlocks:** a thread may not ask a teammate already in its own chain of asks (itself, whoever asked it, and so on, through subagents). The chain is at most four deep.
- **Notifications:** asks made by agents send none (the agent gets the answer); people's asks and mentions do.

**TM-D10. Notifications: an inbox in the console, for what needs or concerns a person.**
- **Kinds and recipients:**
  - `approval`: a call waits for a decision; to the thread's starter.
  - `budget`: a thread stopped at its budget; to the starter.
  - `failed`: a run failed; to the starter.
  - `access`: a thread paused because its starter lost access; to the starter.
  - `done`: a teammate finished an ask a person made; to the asker.
  - `ask_failed`: an ask could not start; to the asker.
  - `routine_paused`: Hearth paused a routine; to the person it runs as and its creator.
- **Written in the same transaction** as the event they describe.
- **Not a flood:** one unread notification per person, thread and kind, refreshed in place.
- **Delivery:**
  - The console polls the unread count (every 20 s) and shows it on an Inbox link; the Inbox page lists notifications and marks them read.
  - Opt-in browser notifications while a console tab is open (the Notification API: no service worker, no push service).
  - `hearth inbox` in the CLI.
- **Not here:** push to closed browsers (Web Push needs a vendor's push service), and email, chat or webhook delivery (BYO later, behind an SSRF guard).

Phase 2 evidence (2026-10-17):
- **Server:**
  - `message_turn`: parses mentions, addressed versus in passing, `user.note`, `mention.sent` and `mention.refused`.
  - In `threads/teammates.rs`:
    - `ask_from` with `Via`;
    - `insert_ask` with source and via;
    - the source context added to the preamble;
    - `ask_teammate` and `teammate_result` (an outside tool, a person's permission checked through `MachineAccess`, the chain of asks capped at 4, a 10-minute wait);
    - a new `MachineAccess::dispatch_teammate`.
  - `notifications.rs`: notify with refresh-in-place, list, mark read. Hooks sit at a pending approval, a failed, budget-stopped or access-lost ending, a person's ask completed, a person's ask failed, and a routine paused.
  - `GET /api/v1/me/notifications`, `POST /api/v1/me/notifications/read`, and `hearth inbox`.
  - The agent offers 19 built-in tools; the pinned tool list was updated.
- **Console:**
  - an Inbox link with the unread count in the header (polled every 20 s);
  - the Inbox page: links to the thread, teammate or routine, mark read on open, mark all read, show read;
  - opt-in browser notifications for new ones only, while a tab is open;
  - "To @…" on addressed messages, and "Asked @… · its thread" or "Could not ask @…: why" in the thread;
  - the message box takes an addressed message while the agent works.
- **Tests:**
  - 8 Rust tests against Postgres and the scripted model: addressed handover with context and a done notification; mentions in passing, with code, email addresses and unknown handles left alone; a refused mention; an agent's ask (approval, the answer, no done notification); an agent asks only where its person may; no self-chains; notifications (one unread per thread, refreshed, failed and budget, own only, read once); a paused routine and a failed ask.
  - 4 new console tests, 85 in all.
- **Red proofs:** 22 of 22 (16 server, 6 console).
  - One stayed green at first: the agent-permission test used a person with no access at all, so a weaker permission refused him too. The test now gives him a viewer grant, and the mutation fails it.
- **`scripts/smoke-groups.sh` on a real Firecracker machine: 16 of 16 checks, plus Playwright 3 of 3.**
  - @reviewer, addressed in a thread, answered from the thread's context, and that thread's agent did not run.
  - An agent's `ask_teammate` waited for alice's approval, then returned the reviewer's answer.
  - `hearth inbox` listed the approval and the finished ask.
  - The browser showed the inbox and the mention notes. A browser notification arrived for an ask finished while the page was open (recorded through Playwright's notification permission).
- **Found and fixed by the smoke:**
  - the folded preamble scrolled without keyboard access;
  - inbox links on the page background fell below AA contrast (now in a card);
  - the phone header squeezed the account row (now it wraps);
  - the browser-notification checkbox broke from its label.
- **Also re-run:** `smoke-teammates.sh` 26 of 26. Workspace 558 passed, 0 failed (70 suites); clippy clean.
- **Not done:** push to closed browsers, email, chat and webhook delivery. Notifications are kept forever, with no retention yet.

Data (migration 0013):
- `teammate_asks` gains `source_thread` and `via` (`person`, `mention`, `agent`); the ask trigger covers them.
- `notifications`: person, team, kind, title, body, thread, teammate or routine, created and read times. Only `read_at` may change, and only once.

## Data model (migration 0012)

- **`teammates`:** id, team, handle (unique per team among those not removed; `^[a-z][a-z0-9-]{0,30}$`), name, home machine (unique among those not removed), brief, model, mode, workdir, verify, token budget, created by and when, updated at, removed at and by.
  - Identity never changes; a removed teammate stays removed. No deletes.
- **`teammate_asks`:** id, teammate, asked by, message, optional title, state, detail, created at, started at.
  - The state moves only `queued → starting → started`, `starting → queued` (a cut-off start), `queued → cancelled` and `queued|starting → failed`. A trigger enforces this; no deletes.
- **`threads`:**
  - `teammate_id`, for every thread run as a teammate's work;
  - `teammate_ask_id` (unique), for one an ask started;
  - `preamble`, the snapshotted brief and memory, part of the system prompt and the profile digest.
- **`routines`:** `teammate_id`.

## Authorization (added to `authorize()` and its table test)

| Action | Needs |
|---|---|
| seeing a teammate, its inbox and its work | `viewer` on its home machine (a team's list shows only the teammates you can see) |
| `teammate.create`, `teammate.update`, `teammate.remove` | `editor` on the home machine |
| `teammate.ask`, and cancelling a queued ask | `editor` on the home machine |
| a teammate thread's tool calls | the person it acts as, still `editor` (unchanged, T-D4) |

## API and CLI

- `GET`/`POST /api/v1/teams/{team}/teammates`;
- `GET`/`PATCH`/`DELETE /api/v1/teams/{team}/teammates/{handle}`;
- `POST …/{handle}/asks`, and `POST …/{handle}/asks/{id}/cancel`;
- routines take an optional `teammate` handle.

CLI: `hearth teammate list <team>`, `add <team>/<machine> <handle> --brief … [--name …] [defaults]`, `show <team> <handle>`, `edit`, `ask <team> <handle> '<message>' [--attach]`, `cancel <team> <handle> <ask>`, `rm`; `hearth routine add … --teammate <handle>`.

## Pieces

One at a time, tests and red proofs with each:
1. Migration 0012, the teammate service (create, list, show, update, remove), the inbox and its dispatcher, the preamble, routines naming a teammate, HTTP and authorization.
2. The CLI.
3. Console: the Teammates page, a teammate's page, attribution on threads, and the routine form's teammate choice.
4. `scripts/smoke-teammates.sh` on a real machine, with Playwright at phone and desktop widths.

## Risks

| Risk | Response |
|---|---|
| The inbox stalls behind a thread waiting for an approval | The teammate's status says so, and the waiting asks can be cancelled. Approving or cancelling the thread frees it. |
| The memory section grows the prompt | Fixed limits (5 threads × 400 characters, 20 tasks), measured in the tests. It is a snapshot, so a thread's cache prefix stays stable. |
| A person asks someone else's teammate to act with the asker's own rights | That is the rule (TM-D1): the asker must be an editor on the home machine, the thread acts as the asker, and the journal and audit name the asker. |
| Two control planes dispatch the same ask | The teammate row is locked while an ask is claimed, a unique thread per ask, and a `starting` state that only one claim can set. |

## Not in this plan

- Mentions, agents asking teammates, and notifications: built in phase 2 (above).
- Teammate-to-teammate handoffs other than an agent's `ask_teammate`.
- Bot accounts on forges (slice 5).
- Profiles in the Lisp kernel (D7).
