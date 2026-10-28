# `bash` calls that outlive their control plane

Status: approved, not built. Drafted 2026-10-28 from
`slice-2/control-plane` `d45572c`. The owner approved D1 to D3 as written on
2026-10-28.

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
| `lock` | wrapper, `flock` held for its lifetime | the group leader is alive |
| `pgid` | wrapper, after taking the lock (tmp + `mv`) | the group to signal for a cancel or timeout |
| `started` | launcher, before the command | marker for the file records (`command_changes`), as `marked_group_script` does in `$TMPDIR` today, with the same 20 ms delay |
| `out`, `err` | the command | its stdout and stderr |
| `status` | wrapper, after the command exits (tmp + `mv`) | exit status. Absent with a free lock means the group was killed |

The command runs with fd 9 closed (`9>&-`). Its descendants therefore never
hold the lock, and one that daemonizes cannot make the call look alive. This
gives the same "the leader exited" meaning that `setsid -w` has today.

## One channel on the normal path

The control plane sends one script, as it does today. The script has three
phases:

1. **Launch.** `mkdir` the call directory. If it already exists, skip to
   phase 2: someone launched this call before, and `mkdir` is the
   once-only guard. Otherwise write `started` and start the wrapper with
   `setsid`, stdin `/dev/null`, in the background. Wait for `pgid`, then
   print `hearth-pgid=<n>` on stderr, as `group_script` does now, so
   cancel and timeout work unchanged.
2. **Wait.** `flock -s lock true`. This blocks until the wrapper exits, with
   no polling.
3. **Report.** Print the status, the byte sizes of `out` and `err`, and
   their head and tail (enough bytes for the existing 30,000-character
   cap, read with `head -c` and `tail -c`, so a large output never crosses
   the wire in full). Then read one line from stdin.

The control plane journals `tool.result` as now, then writes `ack` on the
channel. The script removes the directory and exits. The directory is
removed only after the result is journaled. If the channel drops before the
ack, the directory stays. Recovery never visits a finished call, so a stale
directory is swept later (below).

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
| directory present, no `status`, lock free | `uncertain`, as today: the group was killed, or the machine stopped |
| no directory, call started less than 7 days ago | never launched (the old process stopped before phase 1). Launch it now: `mkdir` still stops a late launch from the old process |
| no directory, older | `uncertain` (it may have been swept) |
| machine unreachable | `uncertain`, as today, with reason "could not reach the machine to collect the result" |

Each reattachment journals `tool.reattached {call_id, found}` before the
result, so the trail says how the result was obtained. Uncertain outcomes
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
than 7 days. These are left behind by a dropped ack or an `uncertain`
call. A directory whose lock is held is never removed. The 7-day bound is
the same one takeover uses to tell "never launched" from "swept".

## Decisions (approved 2026-10-28)

**D1. Where the directory lives: `$HOME/.local/state`, not `$TMPDIR`.** The
state directory survives a machine stop and start, so a command that
finished just before an idle stop can still be collected. `$TMPDIR` may be
a tmpfs cleared at boot. *Cost:* call output sits on the machine's disk
until it is acknowledged or swept. A command that writes gigabytes fills
the guest disk where today it fills only a pipe.

**D2. `flock` from util-linux in the guest.** It makes waiting free of
polling and gives a precise "leader alive" test. Step 1 checks that
`flock` is on `PINNED_PATH` in the guest image. If it is not, the fallback
is `kill -0 -<pgid>` in a backoff loop (from 10 ms up to 500 ms). That
gives up to 500 ms of extra latency on long calls and a pgid-reuse window
after a reboot.

**D3. Opt-in first.** `[tools] detached_bash = true` in `control.toml`, off
by default for one release, as `[checkpoints]` was. Off, the bash path
issues the same script and queries as today. Flip the default after a live
run with a deploy during a turn.

## Steps

1. Check that the guest image has `flock` (D2). Write `detached_script` and
   `reattach_script` next to `group_script` in `sshexec.rs`, with an expect
   test of the rendered scripts. Add a property test that `<key>` is a
   fixed-length hex string for any `call_id`.
2. `tools::bash` takes the detached path when configured and not pinned.
   Parse the report, then ack. Move `command_changes` onto the `started`
   marker.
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

## Red proofs (`tests/mutations/`)

| Name | Guard |
| --- | --- |
| `detached-bash-survives-a-restart` | a call whose control plane stopped mid-command reports the command's real output, not `uncertain` |
| `detached-launch-runs-once` | two launches of one call run the command once (the `mkdir` guard) |
| `killed-detached-call-is-uncertain` | a group killed without `status` is `uncertain`, never `done` |
| `call-dir-outlives-the-journal` | the directory is not removed before `tool.result` is journaled |
| `old-missing-dir-is-not-relaunched` | a missing directory for a call older than the sweep age is `uncertain`, not launched |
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
