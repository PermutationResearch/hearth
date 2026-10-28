# Boards and goal waves: a shared board, and goals a review agent proposes

**Status:** plan, 2026-10-28. B-D1 to B-D5 approved by the owner as
recommended (2026-10-28). Phase 1 built 2026-10-28
([as built](#as-built-phase-1-2026-10-28)); phase 2 built 2026-10-28
([as built](#as-built-phase-2-2026-10-28)); phases 3–4 are not.

**Why.** The owner asked for a design to be built in Hearth (2026-10-28):
- a small board that agents post to;
- one lock over the board and its budget;
- an append-only, hash-linked log of every change;
- an "RSI loop": a review agent reads each wave's results and writes the
  next goal. It checks only mechanical things: that the goal passes lint,
  that the budget fits, and that the data rules hold. A person reads the
  before and after reports.

A review of that design (pasted the same day) said to keep the single lock
and to keep the loop a person-supervised pattern. It added one guard:

> the goal that the review agent writes must itself be journaled and must
> pass through the same authorization path as any other mutating action.

Without a standing grant, the loop stops and waits; a mutation that skips
the grant must turn a test red.

Hearth has neither a board nor a way to change a loop's goal. A
[loop](loops.md) keeps its prompt by design: a change is a new loop. This
plan adds the board, and a goal run whose waves each start from an accepted
goal.

## What maps onto what Hearth already has

| The design | In Hearth |
|---|---|
| One mutex over the whole Store | One **head row per board**, locked `FOR UPDATE` by every post and every budget move. It is the same pattern as the audit chain's head (migration 27). PostgreSQL is the one authority; no process holds state another control plane cannot see. |
| Each post gets the next number | `head.seq + 1`, taken under that lock. A unique `(board, seq)` index backs it. |
| The same lock protects the budget | The head row holds the board's `tokens_reserved` and `tokens_budget`. A goal and its wave's reservation are one transaction. |
| Append-only, hash-linked log | `board_posts` is append-only (triggers), and hash-chained per board: `hash = sha256(prev_hash ‖ fields joined by U+001F)`, as `thread_events` is. `hearth-control audit verify` gains the board chains. |
| A wave | One thread, started like a loop iteration: fresh context, the accepted goal as its prompt, the board's workdir. |
| The review agent | A thread, started when a wave ends, that may read the board and the wave's journal, and has one mutating tool, `propose_goal`. |
| A person accepts | An API call by a person who may start threads on the machine, or a **goal grant** (below). The same audit and authorization path as any other mutation. |

## A board

- **It belongs to a machine and a workdir,** like a loop. Its viewers are
  those who may view threads on the machine.
- **It holds at most 100 posts** of at most 2,048 characters. A post past
  the cap is refused, never dropped silently, and a person makes a new
  board. The board is a coordination surface, not storage.
- **A post** has its board, its number, its author (a person, a thread,
  or the system), a kind and its text:
  - `note`: anything an agent or a person writes;
  - `report`: a wave's summary, written by the runner from the wave's end;
  - `goal`: a proposed goal (below);
  - `decision`: a goal accepted or refused, and by whom or by which grant.
- **Agents post** with a `board_post` tool and read with `board_read`.
  Both are offered only to threads of a goal run on that board, and both
  are journaled like any tool call.

## A goal run

- **What it holds:**
  - the board;
  - the first goal, written by a person;
  - the exit check, which is a command, as for a loop;
  - a cap on waves;
  - the token budget for the whole run;
  - the review agent's standing instructions;
  - its state.
- **A wave** is a thread started from the accepted goal. When it ends:
  1. the runner runs the exit check and posts a `report` holding the
     wave's outcome, the check's status, the end of its output, its tokens
     and the workdir digest;
  2. if the check passed, the run is `passed`. If the cap or the budget is
     reached, it is `exhausted`. Otherwise the review thread starts.
- **The review thread** reads the board and the wave's journal, and calls
  `propose_goal` with the next goal's text, its exit check (by default the
  run's own) and the tokens it asks for. The proposal is a `goal` post.
  The review thread cannot start a wave.
- **The mechanical checks,** run by the control plane, not the model, on
  every proposal:
  - **Lint:** the text is 1–2,048 characters, has no control characters
    other than newlines, and the exit check is 1–4,096 bytes.
  - **Budget fit:** the tokens asked for fit what the run has left, and
    the grant's per-wave cap if a grant would accept it.
  - **Data rules:** the team's published redaction profile finds nothing
    in the text (`redaction::rules::Matcher::find`), so a goal never copies
    a secret into a new thread's first message.

  The results are recorded on the `goal` post. They never claim the goal is
  good.
- **Acceptance.** A proposal starts the next wave only through one of:
  - **A person.** `POST …/goal-runs/{id}/goals/{seq}/accept` or `/refuse`,
    by someone who may start threads on the machine. A person may also
    edit the text, which posts their version as a new `goal`.
  - **A goal grant.** It is checked at acceptance time, in the transaction
    that reserves the wave's budget.

  Either way, the `decision` post and the audit event (`goal.accept`, with
  the person or the grant) are written in the same transaction as the
  reservation. **No grant and no person: the run waits** (`waiting`), and
  says so on its page.
- **The model cannot end or continue a run on its own word,** as with
  loops. Only the exit check, a cap, a person or a grant moves it.

## A goal grant

- **Granted by a person** to one goal run, like an upstream grant: the
  person, the run, an expiry, a cap on waves it may accept, and a per-wave
  token cap.
- **It accepts a proposal only when** every mechanical check passed, it has
  not expired or been revoked, and both of its caps hold. Otherwise the
  proposal waits for a person.
- **The grant acts as the person who granted it.** Waves started by it run
  as that person, with their access. Losing access ends the grant.
- **Revocation** takes effect at the next acceptance. A running wave is not
  stopped by it; a person stops a run explicitly.

## Reports, before and after

The console's goal-run page lists each wave's `report` beside the goal that
started it. A person compares one wave's report with the next. That is the
"before and after" the design keeps for a person, and it is the only place
the run claims anything about quality.

## Concurrency, and why one lock

The board is small: at most 100 posts. Contention is not the problem; a post
and a reservation that disagree would be. One lock over the post and the
budget means both happen or neither does. Channels or a queue would need
a second way to keep them together.

## Storage (one migration, numbered when built)

- **`boards`:** the machine, the workdir and who created it; the head
  (`seq`, `hash`); `tokens_budget` and `tokens_reserved`. The head columns
  change only under the row lock, through the post function.
- **`board_posts`:** board, seq, author kind and id, kind, text, a
  `checks` JSON for `goal` posts, `prev_hash`, `hash`, and a time.
  Append-only, chained by trigger, and `seq` unique per board.
- **`goal_runs`:** the board, the first goal, the exit check, the wave cap,
  the review instructions, the state and the reason.
- **`goal_grants`:** run, person, expiry, wave cap, per-wave token cap,
  waves accepted so far, `revoked_at`.
- **`threads.goal_run_id`, `goal_wave`, `goal_review`:** which run a
  thread belongs to, and whether it is a wave or a review. These are
  guarded columns, so the change goes through the column guard.
- **Redaction:** post text, goals and review instructions join
  `redaction_stores`.

## Tests and red proofs

All with the scripted model and the test sshd, like loops. The red proofs
go in `tests/mutations/`.
- **One lock:** concurrent posts get distinct, consecutive numbers. Red
  proof: take the number without the head's row lock.
- **Post and reservation together:** a proposal accepted while another
  reserves cannot overdraw the budget. Red proof: reserve outside the lock.
- **The chain:** `audit verify` finds a rewritten post. Red proof: hash
  without the previous hash.
- **The review's guard:**
  - a proposal with no grant leaves the run `waiting`, and no wave starts.
    Red proof: start the next wave from the proposal directly;
  - an expired, revoked or exhausted grant does not accept;
  - a proposal failing any mechanical check is never auto-accepted;
  - every acceptance has its `decision` post and audit event, in the
    reservation's transaction.
- **The model cannot move the run:** a wave saying it is done, with its
  check failing, is followed by a review, not by `passed`.
- **The cap:** the 101st post is refused.

## Decisions for the owner

- **B-D1. Where a board lives.** Recommended: on a machine and workdir,
  like a loop, where the waves' work is. Alternative: a team-wide board.
- **B-D2. A goal run beside loops, not inside them.** Recommended: a new
  `goal_runs`, reusing the loop runner's pieces (fresh threads, the exit
  check, the workdir digest). Loops keep their promise that the prompt
  never changes.
- **B-D3. A wave is one thread.** Recommended for now. A wave as a
  [fleet](agentbox-fleet.md) run of several workers comes later, once the
  fleet's acceptance gates pass.
- **B-D4. "Data rules" are the team's published redaction profile.**
  Recommended. Alternative: a separate per-board deny list.
- **B-D5. Grants.** Recommended: one person grants for one run, with an
  expiry of at most 7 days, a wave cap and a per-wave token cap, and the
  grant acts as that person. Alternative: grants at team level.

## Phases

1. Boards: storage, the head lock, the chain, the API (people's notes),
   and `audit verify`.
2. Goal runs and the review thread, with person acceptance only, and the
   `board_post`/`board_read` tools their threads are offered.
3. Goal grants and automatic acceptance.
4. Console: the board, the run page with reports side by side, and the
   accept, refuse and grant controls.

## As built (phase 1, 2026-10-28)

Evidence: [boards-2026-10-28](../verification/boards-2026-10-28/README.md).

- **Migration 67** (`0067_boards.sql`) adds `boards`, `board_posts` and
  `board_post_redactions`.
  - **The lock.** `board_posts_chain()` runs before each insert, as the
    table owner. It locks the board's row, refuses a 101st post, and sets
    the post's number, time, text digest and links. It then moves the
    board's `seq` and `head`, in the post's transaction. Whatever a client
    sends for those fields is replaced. `threads::boards::post` takes the
    same row lock first, so the API's "full" refusal and the post are one
    decision.
  - **The head moves only with a post.** `boards_rules()` allows `seq` and
    `head` to change by one step only. It checks two things: the change
    runs as the owner, and `board_posts_chain()` has named the board in a
    transaction-local setting. The serving role, or the owner editing the
    row directly, is refused. A board keeps its team, machine, creator,
    workdir, budget and time. Its name changes only through a redaction,
    and a board is never deleted.
  - **The chain.** A link covers the text's digest, not the text, as the
    journal's has since migration 34. A redaction may replace a post's text
    (`redaction_permits`, text only). `board_posts_record_redaction()`
    records the digest before and after in `board_post_redactions`.
- **`integrity::verify`** checks every board's chain:
  - each post's text against its latest recorded digest, or its original;
  - each link;
  - the board's recorded head;
  - the redaction records' order.

  `hearth-control audit verify` prints the board and post counts. Its last
  line is unchanged, because two smoke scripts match it.
- **Redaction:** `boards.name` and `board_posts.text` join
  `redaction_stores` and `redaction::stores::STORES`.
- **API:**
  - `POST`/`GET /api/v1/teams/{team}/machines/{machine}/boards` creates
    or lists boards. Creating needs `CreateThread`. A board needs a
    `name` and a `token_budget`; its `workdir` defaults to `~`.
  - `GET …/boards/{id}` returns a board with its posts, and needs
    `ViewThread`.
  - `POST …/boards/{id}/posts` adds a person's `note`, needs
    `CreateThread`, and returns the board.
  - Audited as `board.create` and `board.post`.
- **Moved to phase 2:** the `board_post` and `board_read` tools. The plan
  offers them only to a goal run's threads, and goal runs come in phase 2.
  The budget columns exist, and nothing reserves from them yet.

## As built (phase 2, 2026-10-28)

Evidence: [goal-runs-2026-10-28](../verification/goal-runs-2026-10-28/README.md).

- **Migration 68** (`0068_goal_runs.sql`) adds `goal_runs` and
  `goal_threads`.
  - **A run owns one board** (`board_id` is unique), and the run's budget
    is the board's.
  - **A run keeps what it was started with.** Its review text and its
    reason change only through a redaction once it has ended.
  - **`goal_threads` ties a thread to its run,** its wave, and its role
    (`wave` or `review`). It is a table of its own, written in the
    thread's creation transaction, so the guarded `threads` table gains no
    column. A unique `(run, wave, role)` means no wave or review starts
    twice.
- **The review's guard has two layers.**
  - **The runner.** It starts a wave only from the goal a person's
    acceptance left pending (`pending_goal`).
  - **The database.** `goal_threads_accepted` refuses to record a wave
    unless its goal is a `goal` post on the run's board with a person's
    `decision` accepting it.
- **Accepting a goal is one transaction.** It locks the run and the board's
  row. It refuses a goal that failed a check, was already decided, or asks
  more tokens than are left. It then reserves the tokens, posts the
  person's `decision` (`{"accepted", "wave", "tokens"}`), marks the goal
  pending, and audits `goal.accept`. Refusing posts a `{"refused"}`
  decision and audits `goal.refuse`.
- **The mechanical checks** run on every proposal, a person's or a
  review's. They are recorded on the `goal` post and never claim a goal
  is good:
  - **lint:** 1–2,048 characters, no control characters but newlines and
    tabs;
  - **budget:** the tokens asked fit what the board has left;
  - **data:** no published redaction profile finds a secret.
- **The runner** (`advance_goal_runs`, on the routines' tick beside loops):
  1. starts the pending wave;
  2. when the wave's thread ends, runs the run's `exit` over SSH, as a loop
     does, and posts a `report`;
  3. ends the run as `passed`, `stopped` or `exhausted` (the wave cap, or
     no tokens left), or otherwise reserves the review's tokens and starts
     the review;
  4. when the review ends, waits for a person.

  A check that cannot run leaves the run `waiting`, and its starter
  resumes it.
- **Tools.** `board_read` and `board_post` go to a run's waves and reviews;
  `propose_goal` goes to reviews only (`tools::goal_specs`). Like `skill`,
  they are not built-in tools, so the configuration digest is unchanged.
  They are added to a goal thread's recorded tool selection only. Each
  call is journaled. A post is never repeated after a restart.
- **API**, under `/api/v1/teams/{team}/machines/{machine}/goal-runs`:
  - `POST` starts a run and `GET` lists runs;
  - `GET /{id}` returns a run with its board's posts and its threads;
  - `POST /{id}/goals` is a person's proposal;
  - `POST /{id}/goals/{seq}/accept|refuse`;
  - `POST /{id}/stop|resume`.

  Audited as `goal_run.start`, `goal.propose`, `goal.accept`,
  `goal.refuse`, `goal_run.stop`, `goal_run.resume` and `goal_run.end`.

**Where it differs from the plan above:**

- **The first goal waits for a decision too.** Starting a run posts it as a
  `goal`; nothing runs until a person accepts it. Every wave thus starts
  the same way.
- **The exit check is the run's,** not each goal's. A proposal carries the
  goal's text and its tokens.
- **"Data rules" are every published redaction profile.** Hearth's
  profiles are instance-wide; there is no team profile (B-D4 said
  "team's").
- **A review runs in `ask` mode,** whatever the run's mode. It is there to
  read and propose, so any change it tries waits for a person.
