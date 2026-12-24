# `bash` calls that outlive their control plane

Status: approved, built and tested on `feat/detached-bash` (from
`slice-2/control-plane` `5bad4df`); not merged, not deployed. Drafted 2026-10-28 from `d45572c`. The
owner approved D1 to D3 as written on 2026-10-28. Building it changed three
details, marked *Changed in building* below.

Prompted by Infinity (hydro-project/infinity), which suspends an agent while
a tool runs and takes the result back as an input. Hearth already does that
for approvals, subagents and fleet batches. The part it lacks is a tool call
whose life is not tied to the process that started it.

## The gap

A `bash` call runs as one SSH channel held by the run task
(`tools::bash`, `sshexec::run`, `setsid -w sh -c`). If that control plane
stops while the command runs (a deploy, a crash, a lost lease), the
command's output and exit status go nowhere. The process group usually keeps
running in the guest, because no pty means no hangup, but nobody will read
its result.

On takeover, `resolve_calls` finds the call `running` (`threads/calls.rs`,
the `"running"` arm). `bash` is `Replay::Never`, so the call becomes
`uncertain` and the run ends with `RECONCILIATION`. A person must then
inspect the machine and start another turn.

So every deploy during a turn costs every in-flight `bash` call, including
one that finished a second after the old process exited.

## What changes

A `bash` call that needs approval or changes the machine
(`Replay::Never`, not pinned) runs **detached**. The command keeps its exit
status and output in a directory on the machine, named by the call. Any
control plane can collect them. Pinned read-only calls stay on the current
path, since they are already run again after a restart (`Replay::Safe`).

Still true afterwards:

- A call is never run twice. The guard is now on the machine (`mkdir`), as
  well as in the journal.
- A call whose outcome is unknown is still `uncertain`. What changes is how
  often the outcome is unknown.
- Nothing new is installed in the guest. The scripts use `sh`, `setsid`,
  `flock` and coreutils (D2).

## The call directory

`$HOME/.local/state/hearth/calls/<key>`, mode 0700, owned by the machine
principal (D1). `<key>` is the first 32 hex digits of
`sha256(thread_id ":" call_id)`, so the model's `call_id` never reaches a
path, and any control plane can work the name out without asking the
journal.

| File | Written by | Meaning |
| --- | --- | --- |
| `lock` | wrapper, `flock` held for its lifetime; then each script while it writes the report | the group leader is alive, or a report is being written |
| `pgid` | wrapper, after taking the lock (tmp + `mv`) | the group to signal for a cancel or timeout |
| `out`, `err` | the command | its stdout and stderr, removed once the report is written |
| `status` | wrapper, after the command exits (tmp + `mv`) | exit status. Absent with a free lock means the group was killed |
| `report` | the first script to see the lock free (tmp + `mv`) | what the channel prints: the status, and both ends of `out` and `err` |

The file-record marker stays where `marked_group_script` puts it, in
`${TMPDIR:-/tmp}`, named `hearth-bash-<key>` so a reattaching control plane
lists the same files. The launcher creates it before the command, with the
same 20 ms delay. *Changed in building:* the plan had a `started` file in
the call directory; keeping the marker where `command_changes` already
looks left that function unchanged.

The command runs with fd 9 closed (`9>&-`). Its descendants therefore never
hold the lock, and one that daemonizes cannot make the call look alive. This
gives the same "the leader exited" meaning that `setsid -w` has today.

## One channel on the normal path

The control plane sends one script, as it does today. The script has three
phases:

1. **Launch.** `mkdir` the call directory. If it already exists, skip to
   phase 2: someone launched this call before, and `mkdir` is the
   once-only guard. Otherwise create the marker and start the wrapper with
   `setsid`, stdin `/dev/null`, in the background. Wait for `pgid`, then
   print `hearth-pgid=<n>` on stderr, as `group_script` does now, so
   cancel and timeout work unchanged.
2. **Wait.** `flock lock`. This blocks until the wrapper exits, with no
   polling.
3. **Report.** Unless `report` exists, write it: the status, the byte sizes
   of `out` and `err`, and at most 64 KiB from each end of each (read with
   `head -c` and `tail -c`, so a large output never crosses the wire in
   full; the 30,000-character cap applies after). Then remove `out` and
   `err`, release the lock, and print the report. The lock is exclusive for
   this step: after a restart, the channel that was cut off may still be
   waiting on the machine beside the one that replaced it.

*Changed in building:* the plan had the script wait for an `ack` on stdin
before removing the directory. `sshexec::run` writes stdin and closes it
before the command runs, so an ack would have needed a second channel or a
new interactive runner. The report file gives the same guarantee: what the
channel printed stays on the machine until it is swept, so a control plane
that stopped before journaling the result reads the same report on
takeover. Recovery never visits a finished call, so a stale directory is
swept later (below).

The normal path therefore stays one SSH channel per call and adds no query.

## Cancel and timeout

These work as today: `finish_cleanup` signals `-pgid` on its
pre-authenticated second channel. A timed-out or cancelled call keeps its
current outcome and text, including `reconciliation_required` for a
timeout. The deadline is `started_at + timeout_secs`, both from the
database clock, so a recovered waiter gets the remaining time. Time the
control plane was down counts toward the timeout.

## Takeover

In the `"running"` arm of `resolve_calls`, a detached `bash` call is
**reattached** before `tools::interrupted` is consulted. The run reaches the
machine as usual (`reach`, a new certificate and activity ticket), then runs
phases 2 and 3 against the call directory:

| Found on the machine | Outcome |
| --- | --- |
| `status` present | the real result: `done` or `failed`, with file records |
| lock held | wait with the remaining deadline, then as above (or as a timeout) |
| `report` present | the result it holds |
| directory present, no `status`, lock free | `uncertain`, as today: the group was killed, or the machine stopped |
| no directory | `uncertain`: it was swept, or the old process stopped before phase 1 |
| machine unreachable | `uncertain`, as today, with reason "the machine could not be reached to collect its result" |

*Changed in building:* the plan launched a call with no directory when it
had started less than 7 days ago. A sweep or a manual cleanup could then
run a command twice, so a missing directory is always `uncertain`. The
window it gave up (a crash between journaling `tool.started` and the
`mkdir`) is a few milliseconds wide.

Recovery reattaches only to a call whose `tool.started` recorded
`"detached": true`, so turning `detached_bash` off or on never changes how
an earlier call is recovered. A fleet worker's call is never reattached.

Each reattachment journals `tool.reattached {call_id, tool, found,
reason}` (`found` is `ended` or `lost`) before the result, so the trail says how the result was obtained. Uncertain outcomes
keep the existing friction capture.

## Idle stop

Today a running call holds a machine activity lease through the run's
ticket. While no control plane runs, that lease lapses, and the next idle
sweep could stop a machine whose detached command is still running. The
sweep (`service.rs`, `idle_sweep`) gains one more `NOT EXISTS`: no
`thread_tool_calls` row in state `running` on a `running` thread of that
machine. Recovery runs on start and then periodically, so such a row lasts
until a control plane reattaches.

## Sweeping stale directories

Phase 1 also removes call directories that have a free lock and are older
than 7 days (by the directory's own time, which the report last
changed). These are the reports of finished calls and the files of
`uncertain` ones. A directory whose lock is held is never removed.

## Decisions (approved 2026-10-28)

**D1. Where the directory lives: `$HOME/.local/state`, not `$TMPDIR`.** The
state directory survives a machine stop and start, so a command that
finished just before an idle stop can still be collected. `$TMPDIR` may be
a tmpfs cleared at boot. *Cost:* call output sits on the machine's disk
until it is acknowledged or swept. A command that writes gigabytes fills
the guest disk where today it fills only a pipe.

**D2. `flock` from util-linux in the guest.** It makes waiting free of
polling and gives a precise "leader alive" test. Checked:
`images/nixos/guest.nix` lists `pkgs.util-linux` in
`environment.systemPackages`, so `flock` is on `PINNED_PATH`. The launcher
does poll once, for at most 5 s in 10 ms steps, until the wrapper reports
its group.

**D3. Opt-in first.** `[tools] detached_bash = true` in `control.toml`, off
by default for one release, as `[checkpoints]` was. Off, the bash path
issues the same script and queries as today. Flip the default after a live
run with a deploy during a turn.

## Steps

1. Check that the guest image has `flock` (D2). Write `detached_script` and
   `reattach_script` next to `group_script` in `sshexec.rs`, with tests
   that run them under `sh` (Linux) and of the report parser. Add a
   property test that `<key>` is a fixed-length hex string for any
   `call_id`.
2. `tools::bash` takes the detached path when configured and not pinned,
   and reads the report.
3. Reattachment in `resolve_calls`, with `tool.reattached`.
4. The idle-sweep guard and the stale-directory sweep.
5. Query budgets in `otel_traces`: the normal path is unchanged, and a
   reattachment costs a measured number of queries.
6. A live run on a real machine: a `sleep 30; echo done` call, restart the
   control plane at 10 s, and confirm the turn answers with `done`.

Tests use the real sshd fixture (`tests/common/sshd.rs`) on `fcnest`
through `scripts/lima-dev.sh`. A restart is simulated the way
`restarted_threads` does in `fleet_wakeup.rs`: a second `Threads` over the
same database once the lease has expired.

## Verification (2026-10-28, fcnest)

Run on `feat/detached-bash` at `489c8c6` and `0dcdb9d`, in fcnest with
the toolroot's cargo and rustc 1.93 (debug test profile, `-j1`) and a
private PostgreSQL 18. `scripts/lima-dev.sh` needs the VM's own cargo and
Postgres, which this fcnest lacks, so the checks ran the same selectors
directly.

- `hearth-control` lib: 77 passed, including the 18 `sshexec` tests (the
  report parser, the call key property, and the scripts run under `sh`).
- `--test detached_calls`: 7 passed.
- `thread_tools` 39, `otel_traces` 7 (query budgets unchanged), `threads`
  21, `command_writes` 5, `multi_instance` 5, `read_only_commands` 11,
  `tool_replay` 7: all passed.
- Red proofs: all eight below caught, each by its `expect`.
  `uncertain-call-never-rerun` was remade for the reattach arm and caught.
  `interrupted-call-replays-only-when-safe` was caught unchanged. Both of
  those were replayed through the guest's cargo in debug, not their
  committed `lima-dev.sh --release` command.

Not run: clippy (no clippy in the guest; the Mac had 2.4 GiB free on `/`),
the full `hearth-control` suite, a measured query budget for a
reattachment (step 5), and the live run (step 6).

## Red proofs (`tests/mutations/`)

| Name | Guard |
| --- | --- |
| `detached-bash-survives-a-restart` | a call whose control plane stopped mid-command reports the command's real output, not `uncertain` |
| `detached-launch-runs-once` | two launches of one call run the command once (the `mkdir` guard) |
| `killed-detached-call-is-uncertain` | a group killed without `status` is `uncertain`, never `done` |
| `report-outlives-the-channel` | the report stays on the machine after the channel printed it |
| `missing-dir-is-uncertain` | a call whose directory is gone is `uncertain`, not launched again |
| `idle-sweep-spares-a-running-call` | a machine with a running call on a running thread is not stopped after its activity lease lapses |
| `descendants-do-not-hold-the-lock` | a command that backgrounds a long-lived child still reports when its leader exits |
| `detached-bash-is-opt-in` | without `detached_bash`, a call sends today's script |

## Not in this plan

- **Parking the run while the command runs**, Infinity-style: releasing the
  lease and waking on the result. At Hearth's concurrency (tens to hundreds
  of runs per control plane) a waiting tokio task costs nearly nothing, and
  a parked run would need a waker on the machine or a poller. Reattaching
  gives the restart safety without either.
- `verify` commands, `debug`, the LSP tools, `write_file` and `edit_file`.
  `verify` has the same gap and should follow once `bash` is proven. The
  others are short. A file write could instead become safe to run again
  through a content-hash check.
- A guest-side timeout backstop for a command whose control plane never
  comes back.
- Native-runtime turns (`codex`, `claude_agent`), whose tools run inside
  the provider process.
- Fleet workers.
