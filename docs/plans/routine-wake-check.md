# Routine wake checks: no model call when there is nothing to do

**Status:** decisions RW-1 to RW-6 approved as recommended, 2026-11-24. Nothing is
built. Each piece still needs its own go-ahead.

Checked read-only against `~/hearth` at 77414255 (`slice-2/control-plane`) plus its
uncommitted changes. Other branches and open PRs were not read.

## Why

A routine that fires every 30 minutes starts a thread and calls the model every
30 minutes, even when nothing has changed since the last firing. The model then
reads the situation and says there is nothing to do. That costs a model call and
sometimes a machine boot, and the thread adds noise to the machine's history.

The idea comes from notes on an agent setup the owner shared on 2026-11-24. They
said agents wake on a schedule or on outside events, that every wake-up should
run under the person's own authority and budget, and that a cheap check should
run before any model call.

## Goal

Done means:
1. A routine can carry a wake check. When the check finds nothing new, the
   firing is recorded as `skipped_quiet` with what the check read. No thread
   starts, no model is called and no machine is woken.
2. When the check finds something, the firing starts its thread as today, and
   the thread's first message says what the check found.
3. The check acts as the person the routine runs as, and reads only what that
   person may read.
4. A firing does not start once the person's monthly budget on the team is
   spent.
5. The firing history shows quiet skips without burying the firings that ran.

## What already exists

Most of the wake-up side is built. What is missing is the check and the budget
gate.

- **Routines run as the person.** Each firing starts a thread as `runs_as`
  through the same `create` a person's request uses
  (`crates/hearth-control/src/threads/routines.rs:1-12`). If that person loses
  access, the routine pauses and says why.
- **Firings are bounded one at a time.** Each thread gets a token budget
  (default 200,000, `routines.rs:32`). Firings come at least
  `routine_min_interval_secs` apart (default 300, `config.rs:23`). A firing
  is skipped as `skipped_busy` while the routine's last thread still works
  (`claim_due`, `routines.rs:591`). Missed times fire once.
- **Firings are recorded.** `routine_firings` (migration 0011) holds one row
  per routine and due time. Its outcome is written once: `started`,
  `skipped_busy`, `skipped_access`, `failed` or `uncertain` (the outcomes were
  widened in migration 0079). A firing cut off by a restart is settled as
  `uncertain` after 300 s (`settle_cut_off_firings`, `routines.rs:776`).
- **Outside events already wake agents directly.** A GitHub issue label puts an
  ask in a teammate's inbox (`github_issue_trigger.rs`, migration 0084), and
  inbox asks start one at a time. An event wake-up always has something to do,
  so this plan does not touch it.
- **Loops already run a check, but after the work.** A loop's exit check runs
  over SSH as the thread's starter once an iteration ends (`threads/loops.rs:754`).
  It decides whether to stop, not whether to start.
- **Reaching a machine wakes it.** `MachineAccess::open` wakes the machine and
  counts it as in use (`threads/mod.rs:535-540`). The agent certificate is
  issued for one thread and one call (`http.rs:3811`). Hearth has no VM
  resume, so a stopped machine is a cold boot.
- **The person's monthly budget already counts built-in spend, but nothing
  stops a built-in thread on it.** `gateway_budgets` (migration 0020) holds a
  monthly limit in micro-dollars per team and per person. `spending()`
  (`gateway_accounting.rs:645`) adds up the month's built-in model calls (the
  `model_calls_accounted` view, migration 0050), gateway reservations and
  comparison reservations. Only gateway admission refuses on
  it (`gateway_accounting.rs:337-370`). A built-in thread is stopped only by
  its own token budget and the budgets above it in its chain (`budget_refuses`,
  `threads/run.rs:1204`).

So today a routine's spend is bounded per firing, not per person. At the
default minimum interval, one routine can start 288 threads a day of up to
200,000 tokens each.

## The design

### Where the check runs

`start_firing` (`routines.rs:652`) gets three steps before it calls `fire`. They
run in order, the cheapest first, and the first that stops the firing settles it:

1. **Access.** The same check a thread start makes, as `runs_as`. Nothing is
   read before it passes. Refused: `skipped_access`, and the routine pauses,
   as today.
2. **Budget** (piece 2). The person's month spend against their limit.
   Spent: `skipped_budget`. The routine does not pause, since next month or a
   raised limit lets it go on.
3. **Wake check** (piece 1). Nothing new: `skipped_quiet`. Something new:
   go on to `fire`, with what the check found.

The firing row already exists with no outcome when these steps run (`claim_due`
inserts it), so a control plane that restarts mid-check leaves a firing that
`settle_cut_off_firings` marks `uncertain`. No thread exists for it, so there
is nothing to reconcile. The busy skip stays in `claim_due`, ahead of all three.

A person's **run now** (`run_routine`, `routines.rs:471`) skips the wake check:
a person asked for it. Whether it skips the budget step is RW-5.

### Kinds of check

A wake check reads Hearth's own records with fixed queries. It never calls a
model, never reaches the machine and never writes anything except its firing's
row. A routine names one of a short list of kinds, not free SQL:

| Kind | Fires when | Reads |
| --- | --- | --- |
| `ready_tasks` | the machine has at least one ready task | `machine_tasks`, readiness as `tasks.rs` computes it |
| `board_posts` | a named board on the team has posts newer than the last started firing saw | `board_posts.seq` |
| `machine_activity` | thread events on the machine are newer than the last started firing saw, not counting this routine's own threads | `thread_events.machine_seq` |

Which kinds come first is RW-1.

- **`ready_tasks` is a state, not a change.** It fires as long as ready tasks
  exist. A task the agent can't move fires every interval. See Risks.
  `tasks::ready` today takes a thread (`tasks.rs:120`). A firing has none, so it
  needs a machine-scoped variant that treats every working thread's claim as held.
- **`board_posts` and `machine_activity` keep a cursor.** The firing that
  starts records the highest number it saw (`routine_firings.wake_seen`). The
  next check reads past it. Both numbers are given out in commit order, so a
  later number can't become visible before an earlier one:
  - `machine_seq` is assigned under a counter row locked until commit, and
    a `BEFORE INSERT` trigger refuses any event without it (migration 0008);
  - a post locks its board row before it takes the next `seq`
    (`threads/boards.rs:93`).

  `task_events.id` is a plain `bigserial`, which can commit out of order. That is
  why tasks use a state check rather than a cursor.

  Hearth already reads machine events this way. The thread triage scanner keeps
  a `machine_seq` checkpoint per machine and reads past it in bounded batches
  (`thread_triage.rs`, migration 0083). `machine_activity` should reuse its
  query shape.
- **`machine_activity` leaves out the routine's own threads**
  (`threads.routine_firing_id` pointing at this routine's firings). Otherwise
  each firing would wake the next one.

### What the thread is told

When the check finds something, the firing's message is followed by a short,
quoted block of what the check found. For example: the ready tasks' numbers and
titles, the new posts, or how many events from which threads. The block is
capped at 2,000 characters, as a loop's carried check output is. Task titles and
posts are written by people and threads, so the block is quoted data. They have
the same trust level as the open machine tasks a teammate's prompt already
carries (TM-D4).

### Storage (one migration)

- `routines.wake_check`: none, or one kind with its parameters (a board for
  `board_posts`). In Rust it is an enum, so a kind without its parameters can't
  be built. In the database it is a `jsonb` with a `CHECK` on its shape, or a
  kind column plus a nullable board column. Pick whichever the `routines` row
  mapping makes simpler.
- `routine_firings.outcome` adds `skipped_quiet` and `skipped_budget`. As in
  0079, the constraint is dropped and added again.
- `routine_firings.wake_seen bigint`: the cursor a started firing saw.
- `routine_firings.detail` already holds up to 500 characters. A quiet skip
  writes what it read there, for example "no ready tasks" or "board #3: no
  posts after 41".

Choose the migration number when building, after comparing `schema_migrations`
on the live database with the numbers other branches have claimed. The tree is
at 0087, and open branches claim numbers above it.

### API and console

- A routine's create and change bodies take `wake_check`. A board must be on
  the routine's team, and the person saving it must be able to read it.
- The firing list returns the new outcomes and `wake_seen`.
- `web/console/src/pages/MachineThreads.tsx` shows the check on the routine's
  row. The firing history folds a run of quiet skips into one line ("quiet ×14
  since 09:00") so the firings that started stay visible.

### Piece 3, later: a command check on the machine

Some things only the machine can see, such as new commits upstream or a file
that changed. A command check would run a shell command as the person, the way
a loop's exit check does, and fire on exit 0. It is not planned for now because:

- **It wakes a stopped machine.** That is a cold boot, billed compute and
  boot time on every tick. The model call it saves may cost less than the boot.
- **Its certificate has no thread to name.** Certificates are issued per thread
  and call. A check has neither, so it needs a new kind of subject (the
  firing), which changes the authority path.
- **It is a command someone saved that runs as someone else.** It needs the
  same review gate as a routine's verify command (migration 0017).

RW-3 decides whether to build it, and only after piece 1 has shown real use.

## Pieces

1. **Record wake checks.** Migration, the three steps in `start_firing`
   (without the budget step), `ready_tasks` and `machine_activity` (RW-1), the
   message block, API and console. `board_posts` comes later.
2. **Budget gate.** Firings read `spending()` and the person's and team's limits
   before they start, under the rule RW-4 picks. If pieces 1 and 2 are built
   together, they share one migration.
3. **Command check on the machine.** Only if RW-3 says so.

Each piece needs its own go-ahead.

## Tests and red proofs

In `crates/hearth-control/tests/routines.rs`, driven by `fire_due_routines` with
a controlled `now`, as the existing tests are:
- A quiet check settles `skipped_quiet` with its detail. It creates no thread
  row, sends no request to the scripted model server and makes no
  `MachineAccess::open` call.
- A check that finds something starts the thread. The first message carries the
  block, and `wake_seen` is recorded.
- The next check reads past `wake_seen`, and the routine's own thread events
  don't wake it.
- A busy routine still skips as `skipped_busy` before any check runs.
- A person who lost access gets `skipped_access` and a paused routine, and
  nothing is read.
- Run now starts a thread even when the check would be quiet.
- With the budget spent, a firing settles `skipped_budget` and the routine stays
  enabled. With no limit set, the RW-4 rule holds.
- When `board_posts` lands: a board on another team, or one the saver can't
  read, is refused at save.

Red proofs in `tests/mutations/`, each shown to fail without its line:
- Drop the quiet branch, so a thread starts anyway.
- Count the routine's own events in `machine_activity`.
- Advance `wake_seen` on a quiet firing.
- Run the check before the access step.
- Skip the budget step.

The control plane's tests need Linux. Run them through `scripts/lima-dev.sh` in
`fcnest`, as Hearth's AGENTS.md says.

## Decisions

The owner approved all six on 2026-11-24, each as recommended below:
- **RW-1:** `ready_tasks` and `machine_activity` first; `board_posts` later.
- **RW-2:** a check that can't run skips the firing as `failed`, with the
  reason. A removed board also pauses the routine.
- **RW-3:** no command check on the machine for now.
- **RW-4:** no limit set means no cap. A set limit refuses once spend reaches
  it. Unknown cost counts as zero, and the firing's detail says so.
- **RW-5:** run now skips the wake check but not the budget gate.
- **RW-6:** loops get the same budget gate as a follow-up, outside this plan.

The reasoning as it was proposed:

**RW-1. Which check kinds first?** I recommend `ready_tasks` and
`machine_activity`. Between them they cover "is there work queued" and "did
anything happen". `board_posts` can follow when a routine needs it.

**RW-2. A check that can't run: skip or fire?** For example, the database query
fails, or the named board was removed. I recommend skipping, as `failed` with
the reason. The point of the check is to save cost, and firing on an error would
spend it. A removed board also pauses the routine, as a schedule that no longer
reads does today.

**RW-3. Build a command check on the machine?** I recommend not now. Decide
after piece 1 has run on real routines, and only with the firing as the
certificate subject and the verify-review gate.

**RW-4. The budget rule for firings.** Gateway admission refuses when no team
limit is set (`MissingTeamLimit`) or when any call this month has an unknown
cost (`UnknownHistoricalCost`). Copying both rules would stop every routine on
an instance with no budgets set, and on one that uses an unpriced self-hosted
model. I recommend:
- no limit set: no cap;
- a limit set: refuse once spend reaches it;
- unknown cost: treat it as zero and say so in the firing's detail.

The alternative is to copy the gateway's rules exactly, which is stricter and
easier to explain.

The gate runs before the thread starts. A firing that starts just under the
limit can still spend its whole token budget, so the most it can go over is one
firing's budget.

**RW-5. Does run now skip the budget gate?** I recommend no. A person in the
console can raise the limit, and the budget should mean the same for every
start. The wake check is skipped either way.

**RW-6. Should loops use the same budget gate?** Loops also start threads with
no one watching. I recommend yes, as a follow-up to piece 2 at each iteration
start, and not in this plan.

## Risks

- **A quiet check can hide work.** The check might be the wrong kind for the
  routine, or the work might be somewhere the check doesn't look. Mitigations:
  - the firing history shows what each quiet skip read;
  - run now always fires;
  - a later option could fire anyway after N quiet skips in a row.
- **`ready_tasks` fires on a task no one can move.** Each firing then spends a
  full thread. Showing the same tasks in a row of firings in the console makes
  this visible. A later option could skip when the ready set equals the set the
  last started firing saw.
- **A started firing consumes what it saw**, even if its thread then fails.
  The next check won't raise the same events again. This matches today: a
  failed firing isn't retried either.
- **Check cost.** One indexed query per due routine per tick. `routine_tick_secs`
  defaults to 15 s, but a routine is only due at its scheduled time, so the
  checks follow the schedule, not the tick.

## Not verified

- Nothing is compiled or run. Line numbers are from 77414255 plus the dirty tree.
- How a machine-scoped `tasks::ready` should treat a claim by a thread waiting
  for approval.
- Whether any open branch already changes `routine_firings` or `start_firing`.
