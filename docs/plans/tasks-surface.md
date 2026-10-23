# Tasks for people: add, close, board, graph, history, start a thread

**Status:** approved 2026-10-22 by the owner with the five recommended decisions (TS-D1, TS-D2, no priorities, TS-D6 as written, TS-D8 option (b)). All five phases built 2026-10-22.

**Why.** Each machine already keeps a task graph ([T-D11](slice-threads.md)):
tasks, `blocks` links, parents, claims, and an append-only history. Only
agents write it, through `task_add`, `task_claim` and `task_close`. A person
can release a claim and read one flat list on the machine's Threads page.
A person cannot:
- add a task or close one;
- see what blocks what;
- read a task's history (the API serves it, but nothing shows it);
- start work on a task;
- see tasks across the team's machines.

The owner asked for those after comparing two viewers for Beads,
Dicklesworthstone's `beads_viewer` and mgalpert's `beads-viewer`. This plan
takes ideas from them and no code:
- list, board and graph views over one set of tasks;
- "ready" computed from blockers;
- a history per task;
- a ranking by how much work a task unblocks.

One of them carries a license rider, and neither shares Hearth's stack.

## What stays as it is

- **Data, not an orchestrator** (T-D11). Nothing starts threads from the
  graph on its own. Starting a thread on a task is a person's action.
- **A task's text and links never change**, and a closed task stays closed
  ([migration 9](../../crates/hearth-control/migrations/0009_tasks.sql)). A
  mistake is dropped and added again.
- **Readiness is computed when read**, never stored.
- **One graph per machine.** The team view reads across machines; it is not
  a shared graph, and links never cross machines.

## What a person can do

**TS-D1. People add and close tasks.** This extends T-D11, whose tasks were
agent tools only.
- **Add:** a title (1 to 200 characters), a detail (up to 4,000), blockers
  and a parent from the same machine's tasks. The checks are `task_add`'s.
- **Close** as `done` or `dropped`, with a note of 1 to 2,000 characters
  saying what verified it or why it was dropped.
  - Refused while a working thread holds the claim. The refusal names the
    thread; the person releases the claim or cancels the thread first.
  - `task_close` has the same rule for agents today.
- **Release a claim**, as today.

**TS-D2. Start a thread on a ready task.** One request creates a thread on
the task's machine and claims the task for it.
- **The claim is taken in the thread's creating transaction**, so no other
  thread can take the task in between.
- **Only a ready task:** one with an open blocker, or held by a working
  thread, is refused.
- **The first message** names the task (`#id`, title, detail) and its
  blockers' closing notes. It says the thread holds the claim and should
  close the task with `task_close`, saying what verified it. The person may
  add words of their own above it.
- **The mode** is `ask` unless the person picks `auto`, as for any thread a
  person starts (308cc7e).

**TS-D3. Who.** Adding, closing and starting need `editor` on the machine,
as steering a thread does. Reading needs `viewer`. Each write is audited,
like a release.

## Data

- **One migration** (47 if still free; check the latest version first):
  - `machine_tasks` gains `created_by_user` and `closed_by_user`, each a
    `uuid` referencing `users`;
  - a check holds exactly one creator, thread or person, and for a closed
    task exactly one closer;
  - the same migration replaces `machine_tasks_rules` so that
    `created_by_user` joins the columns that never change, while
    `closed_by_user` is set once, at close. `scripts/ledger_column_guard.py`
    refuses a new column on this table unless its guard is replaced in the
    same file.
- **Events:** `task_events.actor_user` already exists, so `created` and
  `closed` events carry the person.
- **Redaction** is unchanged: the new columns are ids, not text.

## API

- **Existing:** `GET .../machines/{machine}/tasks[?all=true]`,
  `GET .../tasks/{id}` (with blockers and events), and
  `POST .../tasks/{id}/release`.
- **New**, under `/api/v1/teams/{team}/machines/{machine}`:
  - `POST /tasks` with `{title, detail?, blocked_by?, parent?}`, returning
    201 and the task;
  - `POST /tasks/{id}/close` with `{outcome, note}`;
  - `POST /tasks/{id}/start` with `{message?, mode?, model?, workdir?}`,
    returning 201 and the thread.
- **New team route:** `GET /api/v1/teams/{team}/tasks?state=&machine=`,
  where `state` is `ready`, `claimed`, `blocked` or `closed`. It reads the
  machines the caller may view, 500 rows at most.
- **`unblocks` on every task row (TS-D4):** how many open tasks wait on it,
  directly or through others. It is computed when read, like readiness.
- **Policy:** new actions `task.add`, `task.close` and `task.start`.
  `Action::ALL` grows by three, and `tests/authz_table.rs` gains their
  columns.

## Console

**TS-D5. A Tasks page per machine**, at `/machines/:team/:name/tasks`. The
machine's header links to it beside Threads and Terminal. The flat list on
the Threads page becomes a count and a link.
- **Board:** columns Ready, Claimed, Stale claim, Blocked, and Done and
  Dropped from the last 7 days.
  - Columns come from the states the server computes.
  - No drag and drop: a column is computed, so moving a card would mean
    nothing. Each card carries buttons instead: Start on Ready, Release on
    Claimed and Stale claim, Close on any open task.
- **Graph:** a Mermaid flowchart of the open tasks and their blockers, drawn
  by the console's existing Pele diagram, so no new library.
  - Nodes are coloured by state; a click opens the task.
  - Over 150 open tasks, it draws the 150 that unblock the most, and says
    how many it left out.
- **List:** today's rows, sortable by age and by `unblocks`.
- **Task panel:** title, detail, parent and children, blockers with their
  state, the claim with a link to its thread, the note, and the history from
  `task_events` (who, when, what), with links to the threads involved.
- **Add form:** title, detail, blockers picked from the machine's tasks, and
  a parent.

**TS-D6. A team Tasks page**, at `/tasks/:team`, in the navigation. It shows
the same board and list across the team's machines, with a machine filter
and the machine on each card. It has no graph, since links stay inside one
machine.
- **Visibility follows machine roles** (2ce0256). A team admin with no role
  on a machine sees none of its tasks here, as elsewhere.

**Live.** Task queries poll every 15 seconds while a tasks page is open, as
the machines page polls usage.

## CLI

**TS-D7.** A `hearth task` group:

```
hearth task list <team>[/<machine>] [--ready | --all]
hearth task show <team>/<machine> <id>
hearth task add <team>/<machine> '<title>' [--detail TEXT] [--blocked-by 3,4] [--parent 2]
hearth task close <team>/<machine> <id> done|dropped '<note>'
hearth task release <team>/<machine> <id>
hearth task start <team>/<machine> <id> [--mode ask|auto] [--message TEXT] [--attach]
```

Output goes through `output.rs` like every command, with control
characters shown as escapes, and `--json` prints the API's rows.

## The agent's task tools in `ask` mode

**TS-D8 (for the owner).** Since 308cc7e a thread a person starts begins in
`ask`. `task_add`, `task_claim` and `task_close` are declared as changes, so
in `ask` each waits for approval, though they only write Hearth's own
records. A thread started on a task (TS-D2) would wait to close it.
- **(a)** Keep: every task change waits.
- **(b) Recommended:** the three run without waiting in `ask`, as `note`
  and `todo` do.
  - A wrong claim is released by a person, and a wrong close is followed by
    a new task.
  - They stay journaled.
  - A team rule could still hold them, if
    [approval rules](approval-rules.md) are built.

## Tests and red proofs

- **API** (`tests/tasks.rs`):
  - a person adds a task with blockers and a parent, and the `created`
    event names the person;
  - a blocker from another machine is refused;
  - a viewer cannot add, close or start (403);
  - closing a task a working thread holds is refused and names it;
  - a closed task cannot be closed again;
  - start claims the task and creates the thread in one transaction, and a
    second start of the same task is refused;
  - start on a blocked task is refused;
  - the team list shows only machines the caller may view;
  - `unblocks` counts waiting tasks through chains.
- **Data:** a task with both creators, or neither, is refused, and
  `created_by_user` never changes.
- **Console (Vitest):**
  - board columns follow the server's states;
  - Start, Release and Close call their routes;
  - the graph source names every open task and blocker, and caps at 150
    with its notice;
  - the task panel lists events in order;
  - the add form's checks.
- **CLI:** each command's request, and escaped output.
- **Replays**, one per guard:
  - the start claims inside the thread's transaction (a defect that claims
    after creating the thread, caught by a test that races two starts);
  - a viewer cannot add;
  - a held task cannot be closed;
  - the team list filters by machine role;
  - the one-creator check;
  - a board column comes from the server's state;
  - the graph cap.

## Phases

1. **Data and API:** the migration, add, close, start, the team list,
   `unblocks`, policy and audit, with tests and replays.
2. **Machine Tasks page:** board, graph, list, task panel, add, close and
   start, and the Threads page's link.
3. **Team Tasks page** and its place in the navigation.
4. **CLI.**
5. **TS-D8**, if the owner picks (b).

## As built (phase 1, 2026-10-22)

- **Migration 47** (`0047_people_tasks.sql`): `created_by_user`,
  `closed_by_user`, the one-creator and one-closer checks, and
  `machine_tasks_rules` replaced so `created_by_user` never changes.
- **`tasks.rs`:** `Actor` (a thread or a person) for `add` and `close`;
  `state` on every row; `unblocks` (a pure count, unit-tested); `across` for
  the team list; `brief` for a started thread's first message.
- **Start:** `Threads::start_task` passes the task in `Origin`, and
  `insert_thread` claims it in the thread's transaction, so a task that is no
  longer ready refuses the thread.
- **Routes:** `POST .../tasks`, `.../tasks/{id}/close`, `.../tasks/{id}/start`
  and `GET /api/v1/teams/{team}/tasks`. Actions `task.add`, `task.close` and
  `task.start` need `editor`; each write is audited.
- **Found while building:** the sidebar's team thread list still showed a
  team admin every machine's threads, though since 2ce0256 viewing a thread
  needs a machine role. It now follows machine roles through the same helper
  as the team task list, `Control::machines_with_work` (its own commit).
- **Evidence:** `tests/tasks.rs` (three new tests, one of them a real race
  between two starts held at the claim by a row lock), the policy table,
  and the full hearth-control suite plain and as `hearth_app`. The replays
  are listed in `tests/mutations/README.md`.

## As built (phase 2, 2026-10-22)

- **`web/console/src/pages/MachineTasks.tsx`** at
  `/machines/:team/:name/tasks`, linked from the machine's header. Board,
  Graph and List are tabs (`?view=`); a task opens in a dialog (`?task=`)
  with its history. Editors add, close, release and start from the board
  and the dialog. Task queries poll every 15 seconds.
- **The graph** is `src/taskGraph.ts`, a pure function: open tasks and their
  open blockers, coloured by state, labels reduced to plain characters, at
  most 150 tasks. Pele draws it as an image, like every diagram in the
  console, so a node cannot be clicked. The graph's tasks are listed under
  it as buttons instead (a change from TS-D5's "a click opens the task").
- **History names people:** the task API's events carry `user_name`, the
  person's display name or email.
- **The Threads page** shows the open and ready counts and links to the
  board, in place of the flat list.
- **Evidence:** Vitest `tests/tasks.test.tsx`, the console typecheck, and
  `tests/tasks.rs`.

## As built (phase 3, 2026-10-22)

- **`web/console/src/pages/TeamTasks.tsx`** at `/tasks/:team`, in the
  navigation after Machines. Board and List across the machines the person
  holds a role on, with each card naming its machine, and a machine filter
  that asks the server for one machine (`?machine=`). A cut list (over 500)
  says so. Actions follow the person's role on each task's machine.
- **Shared views:** the board, the list, the task dialog and the close and
  start dialogs moved to `src/components/TaskViews.tsx`, so the machine and
  team pages draw the same thing. `useTaskActions(team)` takes the machine
  per call, since the routes are per machine.
- **Evidence:** Vitest `tests/team-tasks.test.tsx`, the phase 2 tests
  unchanged, and the console typecheck.

## As built (phase 4, 2026-10-22)

- **`crates/hearth-cli/src/tasks.rs`:** `hearth task list|show|add|close|
  release|start`, as in TS-D7. `list <team>` reads the team route (with
  `--ready` as `?state=ready`, and a note on stderr when the list was cut);
  `list <team>/<machine>` reads the machine's, with `--all` for every closed
  task. `list` and `show` take `--json`. A task number may be written `#7`.
  `close` refuses an outcome other than done or dropped before any request.
  `start` prints the thread id, or follows it with `--attach`.
- **Output** goes through `output.rs`, so a title's control characters are
  shown, not obeyed.
- **Evidence:** `crates/hearth-cli/tests/tasks.rs` (each command's request
  and output) and clippy.

## As built (phase 5, 2026-10-22)

- **`tools::needs_approval`** no longer holds `task_add`, `task_claim` and
  `task_close` in `ask` (`tools::TASK_GRAPH`). They keep `changes: true`, so
  `Spec::replay_on_restart` still never runs one again after a restart: a
  task added twice would be a real duplicate.
- **Hints:** the console's mode hints and `hearth --help` say task updates
  do not wait in `ask`; slice-threads.md T-D4 records it.
- **Evidence:** `tests/tasks.rs`
  `in_ask_mode_task_updates_run_and_a_write_still_waits`.

## Not in this plan

- Editing a task's text or links, reopening a task, priorities, labels, due
  dates, or assigning tasks to people.
- Notifications when a task becomes ready.
- Links across machines, or one graph per team.
- Importing a repository's Beads issues (`.beads/`) as tasks.
- Drag and drop.
- Scheduling: nothing starts threads from the graph on its own (T-D11).

## Decisions for the owner

1. **TS-D1:** people may add and close tasks, extending T-D11.
   Recommended: yes.
2. **TS-D2:** starting a thread on a task claims it in the same transaction
   and starts in `ask` unless `auto` is picked. Recommended: yes.
3. **Priorities:** not in this plan. Order is oldest first, or by
   `unblocks`. Recommended: wait until the board is in use.
4. **TS-D6:** the team page follows machine roles, so a team admin with no
   machine role sees nothing there. Recommended: keep, consistent with
   machine access.
5. **TS-D8:** the agent's task tools in `ask`. Recommended: (b).
