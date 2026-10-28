# Loops: one prompt, a fresh thread each time, until a check passes

**Status:** plan, 2026-10-21. Phase 1 built 2026-10-21 ([as built](#as-built-phase-1-2026-10-21)); phase 2 built 2026-10-28 ([as built](#as-built-phase-2-2026-10-28)); phase 3 is not.

**Why.** The Ralph loop runs a coding agent on the same prompt again and
again, each time with a new context. Its state lives in files: a plan, specs,
build notes, git. It runs until the work is done. Hearth has neither half:
- a thread is one context;
- `verify` retries inside that context (three tries), which is the other
  kind of loop.

A loop gives Hearth the fresh-context kind, with the stop conditions the
original leaves out.

## What Ralph is, and what this takes from it

Facts, as of 2026-10-21:

- **The original** is a shell loop that starts a new agent process on the
  same `PROMPT.md` each time (`while :; do cat PROMPT.md | claude-code ;
  done`). Source: Geoffrey Huntley, "Ralph Wiggum as a software engineer",
  2025-07-14, <https://ghuntley.com/ralph/>.
  - **What each iteration loads:** the plan (`fix_plan.md`) and the specs,
    and nothing else from before.
  - **What its prompt asks:** one item per loop, search before assuming
    something is missing, run the unit's tests, update the plan, commit.
  - **No formal stop.** It runs until the person stops it.
- **Anthropic's `ralph-wiggum` plugin** works differently. A Stop hook feeds
  the same prompt back into the same session, with
  `--max-iterations` and an exact-match `--completion-promise`. Sources:
  <https://github.com/anthropics/claude-code/tree/main/plugins/ralph-wiggum>
  and <https://code.claude.com/docs/en/hooks>.
  - **This is the kind Hearth already has.** It is what `verify` does: a
    failure goes back into the same thread.
- **The author's main warning** is back-pressure: generating is cheap, and
  checking that the right thing was generated is the hard part. Tests, type
  checks and linters do that checking, run one at a time. He also warns of
  placeholder code, of duplicate code written after a search missed
  something, and of a repository left broken.

**This plan takes:**
- the fresh context per iteration;
- state in the machine's files, not in a model's context;
- a check that is a command, not a promise the model makes.

**It adds what the original leaves out:**
- an iteration cap and a token budget, both required;
- a no-progress stop;
- a record of why each loop stopped.

## A loop

A loop belongs to a machine, a workdir and the person who started it, like a
thread. It holds:

| Field | Meaning |
|---|---|
| `prompt` | The prompt every iteration starts with, unchanged |
| `exit` | A command run on the machine after each iteration; exit status 0 ends the loop as `passed` |
| `verify` | Optional: each iteration's own `verify` (fast checks inside the iteration) |
| `max_iterations` | 1–100, required |
| `token_budget` | Required: the most all iterations together may use |
| `no_progress_after` | Stop when this many iterations in a row change nothing in the workdir (default 3) |
| `carry_exit_output` | Whether the next iteration is told the last check's result (default yes) |
| `mode`, `model` | As for a thread |

- **What the model is told.** The loop's prompt is in its system text,
  with the exit check and what ends the loop. The model cannot end a loop by
  saying it is done; only `exit`, a cap, a person or a failure ends it.
- **A starting prompt** (template in the console) follows the original:
  - keep the plan in `PLAN.md` and the specs in `specs/`;
  - do one item;
  - search before writing;
  - run the item's tests;
  - update the plan;
  - commit.

  Hearth does not require that layout.

## An iteration

- **A new thread** on the loop's machine and workdir, as its starter,
  holding the loop's id and its number. It is not a successor: it starts
  with no memory.
- **Its first message** is the prompt, with a fixed header: the iteration's
  number, the cap, and, when `carry_exit_output` is on, the last check's
  exit status and the last 2,000 characters of its output. That header is
  the one place this departs from a pure loop. It is the minimum
  back-pressure from one iteration to the next.
- **Its budget** is what the loop has left. Its usage counts toward the
  loop's.
- **When it ends** (completed, failed, stopped or cancelled), the loop runs
  `exit` and records an iteration row:
  - the thread and its outcome;
  - the exit status;
  - the first 2,000 characters of the output;
  - tokens used;
  - the workdir's state digest (below).
- **What happens next, in order:**
  1. `exit` passed: the loop is `passed`.
  2. A person paused or stopped it: `paused`, or `stopped`.
  3. The cap or the budget is reached: `exhausted`.
  4. No progress for `no_progress_after` iterations: `stalled`.
  5. Otherwise the next iteration starts.
- **The workdir's state digest.** It is the SHA-256 of `git rev-parse HEAD`
  and `git status --porcelain`, or, outside a git repository, of the
  workdir's listing with sizes and times. Two iterations with the same
  digest made no progress.

## The runner

- **Where it runs.** A loop moves on from the routines tick, so no new
  background task is needed. On each tick the runner claims loops whose
  current iteration has ended, `FOR UPDATE SKIP LOCKED`, as due routines are
  claimed, so two control planes never move the same loop.
- **The exit check** runs the way `verify` does: over SSH as the starter, in
  the workdir, with the same time limit and output cap. A check that cannot
  run (the machine is stopped, access was lost) pauses the loop with the
  reason; it is not a failure of the work.
- **One iteration at a time per loop.** A machine may hold more than one
  loop.
- **Restarts.** A control plane that restarts mid-iteration loses nothing:
  the iteration is an ordinary thread, which thread recovery resumes, and
  the loop moves on when it ends.

## Approvals and safety

- **Approvals pause the loop.** A loop in `ask` mode, or one whose
  iteration calls an outside tool, waits for a person's approval like any
  thread. The loop's page says it waits.
- **No unattended way around the rules.** The community playbook runs
  agents with `--dangerously-skip-permissions`, and warns that sooner or
  later one will be compromised. Hearth's loop runs in the team's machine,
  with the same approvals, grants and budgets as a thread; nothing about a
  loop widens them.
- **Every move is audited:** a loop starting, pausing, resuming, stopping
  and ending, and why.

## Storage (one migration)

- **`loops`:**
  - team, machine, started_by, workdir;
  - prompt, exit, verify;
  - max_iterations, token_budget, no_progress_after, carry_exit_output;
  - mode, model;
  - state (`running`, `paused`, `stopping`, `passed`, `exhausted`,
    `stalled`, `stopped`, `failed`), the reason it ended;
  - created_at, ended_at.
  - **A trigger** allows only these moves, and a loop keeps its prompt and
    checks: a change is a new loop.
- **`loop_iterations`:** loop, number, thread, outcome, exit status, output
  excerpt, tokens, state digest, started_at, ended_at. Append-only.
- **`threads.loop_id`.** A guarded column, so the change goes through the
  column guard: its trigger is replaced with the column added.
- **Redaction.** A loop's prompt and checks, and the output excerpts, are
  text, so both tables join `redaction_stores`. Iteration threads are
  scanned as threads.

## API and console

- **The API:**
  - `POST /api/v1/teams/{team}/machines/{machine}/loops` starts a loop.
  - `GET` lists loops; `GET .../loops/{id}` returns a loop with its
    iterations.
  - `POST .../loops/{id}/pause|resume|stop`. Stopping cancels the running
    iteration.
- **In the console:** a Loops section on a machine's page shows each
  iteration's thread, outcome, the check's result and tokens, and the
  loop's budget left.

## Tests and red proofs

All with the scripted model and the test sshd.

- **Fresh context.** Every iteration's thread starts with no memory, and
  its prompt, the header aside, is the loop's prompt. Red proof: start
  iterations as successors.
- **The model cannot end a loop.** An iteration that says it is done, with
  `exit` failing, is followed by another. Red proof: end a loop on the
  model's final answer.
- **Stops.**
  - `exit` passing ends it as `passed`;
  - the cap and the budget end it as `exhausted`;
  - unchanged digests end it as `stalled`.

  Red proof: each stop, removed.
- **One iteration at a time,** and two runners never start the same
  iteration twice. Red proof: claim without the row lock.
- **Recovery.** A runner killed between an iteration's end and the next
  start starts it once, after restart.
- **An exit check that cannot run** pauses the loop with the reason.

## Phases

1. **Storage, the runner and the API,** tested with the scripted model.
   Built 2026-10-21 (below).
2. **The console section and the starting prompt.**
3. **A real loop** on the local model server: a small task with tests as
   `exit`, to measure iterations, tokens and the stops. It is too small a
   model to judge results, but enough to prove the loop works end to end.

## As built (phase 1, 2026-10-21)

Evidence: [loops-2026-10-21](../verification/loops-2026-10-21/README.md).

- **Storage, [migration 42](../../crates/hearth-control/migrations/0042_loops.sql).**
  - **`loops` and `loop_iterations`** as planned.
  - **`threads.loop_id` and `loop_iteration`.**
    - Fixed: `hearth_immutable_provider_binding` is replaced to refuse
      changing them, so the ledger column guard accepts the migration.
    - Shape: an iteration has no parent and no predecessor (a CHECK).
    - A unique index means no iteration starts twice.
- **The runner.**
  - **Where it runs.** In a task of its own on the routines' tick interval,
    not inside the routines tick, so a slow exit check never holds a
    routine up.
  - **How it claims a loop.** A row lock is not held for the check, which
    can run for ten minutes over SSH. The runner instead sets the loop's
    `checking_until` (15 minutes) to claim it, then records the iteration
    in a transaction that locks the loop. The unique index and
    `loop_iterations`' primary key stop a duplicate start or record.
  - **When an iteration has ended.** Its thread is in neither `running`
    nor `waiting_approval`. So `waiting_budget` and `paused_access` count
    as ended too.
  - **What it records.** The *last* 2,000 characters of the check's
    output, where test runners put their summary. That is also what the
    next iteration is shown.
  - **The workdir's digest.** It covers content, not times.
    - In git: HEAD, the status, a hash of `git diff HEAD`, and each
      untracked file's hash.
    - Elsewhere: every file's hash.
  - **The first iteration** always counts as progress.
    `no_progress_after` = N stops the loop when N + 1 digests in a row are
    equal.
  - **A check that cannot run.** It pauses a running loop with the reason,
    and ends a stopping one as `stopped`. Nothing is recorded, so a resume
    checks again.
  - **A pause** takes effect when the running iteration ends. If that
    iteration's check passes, the loop is `passed`.
- **What the model is told.**
  - **The system text.** The loop's standing text is the thread's
    preamble: the check, what ends a loop, and that saying it is done does
    not.
  - **The first message.** The header, then the prompt.
- **Who may do what.**
  - **Starting** needs `CreateThread` on the machine, and **viewing**
    needs `ViewThread`.
  - **Pause and stop** need `CancelThread`. Stopping cancels the running
    iteration.
  - **Resume** is for the loop's starter only, since iterations act as
    them.
  - **The audit:** `loop.start`, `loop.pause`, `loop.resume`, `loop.stop`,
    `loop.move` (a pause by the runner) and `loop.end`.
- **API.**
  - `POST`/`GET /api/v1/teams/{team}/machines/{machine}/loops`;
  - `GET .../loops/{id}` (with `current` and `iterations`);
  - `POST .../loops/{id}/pause|resume|stop`.
- **Not built:** phases 2 and 3.

## As built (phase 2, 2026-10-28)

Evidence: [loops-console-2026-10-28](../verification/loops-console-2026-10-28/README.md).

- **Where the section is.** On the machine's **Threads** page, below
  Routines, not on its overview page. Loops start threads, as routines do,
  and the overview page holds the machine itself: resources, access,
  accounts. Its id is `#loops`.
- **What it shows.** Each loop, newest first:
  - its state;
  - the prompt's first line, the exit check and the workdir;
  - iterations started of the cap, tokens used of the budget and the
    budget left;
  - who started it, and when;
  - the running iteration's thread;
  - why it paused or ended.

  "Iterations" reads the loop and lists each recorded iteration: its thread,
  how that thread ended, the check's result (`passed`, `exit N` or
  `did not finish`) with the end of its output, tokens and when it
  finished. Open loops poll every 2 seconds, others every 15.
- **Who sees which controls.** They mirror the server, which still decides.
  - Anyone who may view the machine sees the loops.
  - Editors start, pause and stop loops. Stop asks first, because it cancels
    the running iteration.
  - Resume appears only to the loop's starter, since its iterations act as
    them. For that, the loop's JSON gains `started_by_id`.
- **The starting prompt** (`STARTING_PROMPT` in `web/console/src/loops.ts`)
  fills a new loop's prompt. It follows the original's habits:
  - the plan in `PLAN.md` and the specs in `specs/`;
  - one item per iteration;
  - search before writing;
  - no placeholders;
  - run the item's tests;
  - update the plan;
  - commit.

  A person edits it freely. "Use the starting prompt" puts it back.
- **New loop form defaults:**
  - at most 10 iterations;
  - 1,000,000 tokens;
  - stop after 3 unchanged iterations;
  - tell each iteration how the last check went;
  - `auto` mode, in `~`.

  The exit check is required. The form checks the server's bounds before
  sending.
- **Not built:** phase 3, a real loop on the local model server.

## Open

- **Routines.** Whether a routine may start a loop, for a nightly loop. It
  fits the model, and is left until a loop has run for real.
- **Parallel loops.** Several loops working one plan in separate worktrees
  are what the HSM `codex-loop` skill's wave mode does. Not planned: one
  loop is one sequence.
