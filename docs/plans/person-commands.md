# Commands a person runs from a thread

Status: built, tested and **merged** into `slice-2/control-plane` at `c210057`
(an ancestor of `80acc79`); the `feat/person-commands` branch also holds it.
Deployed to the live instance on 2026-10-30 (slice-2 `2c4fb8e`), and
qualified on a real machine the same day: see
[Live-machine check](#live-machine-check). Drafted
2026-10-29. The owner chose the person-run path (PC-D1 to PC-D3) on
2026-10-29; PC-D4 to PC-D8 are this plan's defaults, which the owner may
change.

Prompted by Claude Code, where a person can run a command in the chat and the
session sees its output on the next turn. There the output is just context:
nothing records it apart from the chat, an interrupted run leaves no trace,
and nothing separates "the model saw this" from "this was authorized".

## The gap

Hearth already covers the other half. The agent proposes a call, a person
approves it, and the result goes back to the model (`tool.pending`,
`tool.approved`, `tool.result`). What a thread cannot do is let the person
run something themselves and have the agent see it. Today the person opens
the Terminal page, runs the command, and pastes the output into a message.
The paste is unjournaled text, and the agent cannot tell it from anything
else the person typed.

## What changes

The thread's starter can run one shell command on the thread's machine from
the thread: `POST /api/v1/threads/{id}/commands {"command", "timeout_secs"?}`,
or `!command` in the console's composer.

1. **Request.** The thread must be `idle`. The request journals
   `user.command` (actor: the person), claims the thread's lease the way a
   message does and writes its audit row, in one transaction. The event
   names its runner: a SHA-256 of the lease owner it claimed. The thread is `running` while the
   command runs, so a message, an approval or a second command waits.
2. **Run.** The runner reaches the machine with `reach_as` as the person
   (their account, a per-call certificate, the same seam as changes
   snapshots and worktree removal). It journals `command.started` before it
   sends the command. The command runs like an agent `bash` call
   (`tools::run_machine_tool_with`): process group, timeout, cancel, the
   output caps and the list of files it wrote.
3. **Result.** `command.result` ends the run, releases the lease and leaves
   the thread `idle`, in one transaction. Its `state` is `ended`,
   `cancelled`, `uncertain` or `not_run`. A Stop before the machine was
   reached is `cancelled`; the command did not run.
4. **The agent sees it.** The next turn's ask begins with each command the
   person ran since the previous turn and its result, marked as the person's
   own action. Then comes their message. The builtin model, native
   providers, memory and eval rebuilds all build the ask through
   `person_commands::ask`, so memory stays a function of the journal.

### Restart

Recovery takes over the expired lease as for any run and finds the
command's run open:

- `command.started` journaled: the command may have run. The result is
  `uncertain`, and Hearth never sends it again.
- No `command.started`: it never reached the machine. Only the runner the
  request named may send it, so any other runner records `not_run` and does
  not start it late (PC-D6). This does not depend on recovery writing
  `turn.resumed`, which it skips for a blocked thread.

Either way the next ask tells the agent so.

## Decisions

- **PC-D1 (owner, 2026-10-29): the person-bound path.** The command runs as
  the person who asked, through `reach_as`. No new execution privilege.
- **PC-D2 (owner): journaled as `user.command`**, then `command.started` and
  `command.result`. They are separate from the agent's `tool.*` events, so
  the agent's own call records, approvals and replay rules never see them.
- **PC-D3 (owner): the agent reads them as the person's action.** They are
  evidence the person produced, not something the agent was allowed to do
  or may repeat.
- **PC-D4: who.** Only the thread's starter (the person a thread acts as),
  holding `machine.ssh` on its machine. Anyone else could run the command
  over SSH under their own account, but it would land in someone else's
  thread. Audited as `machine.ssh`, with the thread and the command's `seq`,
  in the request's transaction: a command never runs unaudited.
- **PC-D5: approval rules do not apply.** The rules decide what an agent may
  do. Here the person is the one deciding, as on the Terminal page.
- **PC-D6: never started late.** A command that had not reached the machine
  when the control plane stopped is recorded `not_run`, and the person runs
  it again if they still want it. Starting it minutes later, unasked, would
  be a surprise.
- **PC-D7: what the agent reads.** Each command's result is capped at 10,000
  characters (head and tail, as `hearth_optchat::cap_text` does). The result
  event keeps the full text up to the `bash` cap.
- **PC-D8: what it wrote is evidence, not a known write.** `command.result`
  records the files the command wrote. The edit tools' drift checks read
  only the agent's `tool.result` records, so the agent's next edit of such a
  file sees a changed file and must read it first.

## Run inputs and ends

`user.command` joins `RUN_INPUTS` and `command.result` joins `TERMINAL`, so
`open_run`, cancellation (`turn.cancel_requested` after the latest input),
lease renewal and recovery treat a command's run like a turn's. The subagent
and fleet wakeups ask whether the latest *turn* completed, so they read the
new `TURN_ENDS`, which leaves `command.result` out: a command run after a
turn does not stop a wakeup.

## Not in this slice

- Attaching Terminal-page output to a thread. The owner ruled it out
  (2026-10-29): it is weaker evidence and easier to attribute wrongly.
- A Run button on a command the agent wrote in prose. The console offers
  `!` in the composer; there is no separate "proposed command" object.
- Commands while a turn runs or waits. That would need a second lease
  holder on a thread.
- Thread search does not index `command.result` yet.
- Detached person commands (reattach after restart, as `[tools]
  detached_bash` does for the agent).

## Proofs

`crates/hearth-control/tests/person_commands.rs`, against the real test
sshd:

- a command runs as the starter, and the next request to the model carries
  it as the person's, and memory rebuilt from the journal still matches;
- someone who is not the starter is refused, and nothing runs;
- a command waits for no approval in `ask` mode, and is refused while a call
  waits for approval;
- a command cut short by a restart is `uncertain` and runs exactly once;
- a command journaled but never started is `not_run` after a restart and
  never runs;
- a cancel kills the command's process group.

Unit tests in `threads/person_commands.rs` cover the ask's wording and
`console/tests/threads.test.ts` the timeline. Red proofs are under
`tests/mutations/person-command-*` and `console-person-command-timeline`.

The six Rust red proofs, each named for the guarantee it removes, with the
matched text in its `expect` file:

| Proof | Removing the guard makes the test fail with |
|---|---|
| `person-command-never-rerun` | `it ran once` / `uncertain` |
| `person-command-not-started-late` | `never started late` / `not_run` |
| `person-command-only-starter` | `a viewer` / `nothing was journaled` |
| `person-command-waits-for-idle` | `CONFLICT` / `409` / `during` (a second command while one runs) |
| `person-command-in-next-ask` | `the ask carries the command as the person's` |
| `person-command-memory-from-journal` | `memory is still a function of the journal` |

The console proof is `tests/mutations/console-person-command-timeline`
(Vitest), guarding the `!command` entry in the thread timeline.

## As verified, 2026-10-29

At `c210057`, in fcnest (release, `hearth-control` at opt-level 0, `-j 1`,
the VM's Postgres), through a private copy of `scripts/lima-dev.sh` whose
guest tree was `~/hearth-pc`:

- `hearth-control --lib`: 86 passed, including the five
  `threads::person_commands` unit tests.
- `tests/person_commands.rs`: 6 passed. The first run caught a bug:
  a Stop was recorded `uncertain`, because a killed `bash` call always
  reports `reconciliation_required`. Fixed in `c210057`.
- Existing suites the run-input change touches, unchanged and green:
  `threads` 21, `thread_tools` 39, `optchat_journal` 17 (2 ignored),
  `subagents` 7, `subagent_wakes` 4, `fleet_wakeup` 8, `eval_cases` 5,
  `ahp` 7, `multi_instance` 5.
- Red proofs, each applied, run on its own test and reverted: all six Rust
  ones caught, each failing on the assertion it guards (not on a compile
  error, one test ran each). `console-person-command-timeline` caught on
  macOS with Vitest.
- Console on macOS: `tsc --noEmit` for both projects clean;
  `tests/threads.test.ts` 19 passed.

Not run: the full control suite, clippy, a console visual check, and a live
run on a real machine.

## Live-machine check

`scripts/smoke-person-commands.sh --kernel … --rootfs-squashfs …` on a real
Firecracker machine. Over a real guest it asserts:

- the command is accepted (`202`) and `command.started` is journaled exactly
  once;
- the thread is `running` while the command runs, and the command writes its
  marker as the starter;
- the control plane is then killed with `SIGKILL`; after restart and lease
  expiry, recovery records `command.result` with state `uncertain`;
- the marker still holds one line, and both `command.started` and
  `command.result` are still single events after ten more seconds — it never
  ran again and was never started late;
- a later short command ends `ended` and writes its own marker;
- the thread is `idle` again.

**Passed 2026-10-30, 12/12**, on `hearthtest` (Lima, Ubuntu 26.04, systemd
259, kernel 7.0, nested KVM on an M4 Mac), with release binaries of `2c4fb8e`
and a real Firecracker guest (Ubuntu 24.04 rootfs, 512 MiB):

```
PASS  the command is accepted with 202
PASS  it ran once before the restart
PASS  the thread is busy while the command runs
PASS  the interrupted command is uncertain
PASS  it started exactly once
PASS  it produced exactly one result
PASS  it never ran again after the restart
PASS  and no second result arrived
PASS  the thread is idle again
PASS  the second command is accepted
PASS  the short command ended
PASS  it wrote its marker
person-commands: all checks passed
```

Two script fixes came first: the check that the command ran before the
restart now waits up to 15 s for the marker (`command.started` is journaled
before the guest runs the `echo`), and a missing `command.started` prints
each event's payload. Ubuntu 24.04 hosts (systemd 255) cannot run this
check: the filesystem helper's unit needs `PrivatePIDs=` (systemd 257).
