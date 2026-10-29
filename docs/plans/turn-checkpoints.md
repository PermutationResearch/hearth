# A checkpoint at the start of every turn, with retention

Status: built on `feat/checkpoint-caller`, from `slice-2/control-plane`
`642ed78` (fencing and restore, [session-restore](session-restore.md)). The
owner approved this plan on 2026-10-28 with built-in turns included.
Verification: `docs/verification/turn-checkpoints-2026-10-28/`.

## The gap

`ProviderSessions::publish_checkpoint` existed, but nothing in production
called it. Restore (`POST …/machines/{machine}/restore`) therefore had
nothing to restore on a live machine. Nothing pruned checkpoint snapshots
either: each one was kept until its machine was deleted.

The production binary never composes a `NativeRuntime`:
`crates/hearth-control/src/main.rs` has no `with_native_runtime` call, and
only tests build one. The live instance runs `builtin` turns (`run.rs`). So
the caller is in both runners: the native one, for when native composition
ships, and the built-in one, which makes restore usable today.

## When a turn snapshots

- **Native** (`drive_native`, `threads/native_runtime/runner.rs`): right
  after `record_launch` succeeds and before `services.gateway.open`. The
  session holds a live lease, its launch is pinned, and no provider process
  or gateway credential exists yet.
- **Built-in** (`drive_scoped`, `threads/run.rs`): when a fresh turn has
  appended `turn.started`, before its first model call. A recovered run that
  already started takes no second one. Subagent threads (with a parent) take
  none: their disk is the parent's, checkpointed at the parent's turn. Fleet
  workers take none either: they run elsewhere.

A restore to that checkpoint returns the disk to the start of the turn. A
running machine's snapshot is `crash` consistent. Freezing the guest
filesystem stays out of scope.

A built-in checkpoint is published under the run lease, since there is no
provider session there. Its `provider.checkpoint.published` event carries
`"turn": "builtin"` and `turn_seq` instead of a session, run and epoch.
Restore finds it the same way.

## Opt-in

Off by default, switched on by the operator in `control.toml`:

```toml
[checkpoints]
keep = 10        # per machine, 1..=100; absent: turns take none
```

`main.rs` passes it to `Threads::with_checkpoints(keep)`, which refuses a
value outside 1..=100 and a run lease over 300 s at startup. Reasons for
off by default:

- It changes disk use on every host. A snapshot pins the blocks a turn
  overwrites, up to `keep` turns of churn per machine.
- Restore is new and destructive, and has not run against a live machine.
- With checkpoints off, a turn makes no new query and no new host call, so
  every existing query-shape test sees the same queries as before.

There is no per-machine or per-thread switch.

## A failed snapshot

The turn goes on without a restore point.

- The checkpoint step is bounded at 30 s. The host takes its host-wide lock
  for `checkpoint`, so a slow concurrent host operation could otherwise
  stall the turn for up to `rpc_timeout_secs` (180 s). A native turn's
  5-minute agent certificate keeps counting down meanwhile.
- On any failure, the thread gets `provider.checkpoint.failed` with the
  turn's identity and a reason class: `host` (the host refused, failed or
  was unreachable), `timeout`, `conflict` (the journal moved, the turn's
  authority lapsed, or the host reported another snapshot) or `error`.
  Host error text goes to the log only, since it can name pool paths. The
  event is written under the lease recheck, so a runner that lost its lease
  writes nothing.
- Lease loss is not a checkpoint concern: the native runner's
  `store.renew` before launch, and the built-in run's own lease checks,
  still end the turn as before.
- A snapshot taken but not published (timeout, journal moved, crash) stays
  on the host without authority. Retention sweeps it.

## Retention

After a turn that published a checkpoint has ended, in the run task, best
effort, bounded at 60 s. It runs after the turn's end is recorded, so it
delays no answer and never shortens a native turn. A failure is logged and
changes nothing about the turn.

1. The host lists the machine's checkpoint snapshots: op `checkpoints
   {name}`, read-only, with the host's clock.
2. Control reads where each published checkpoint stands from the journal:
   **live**, **retired** (by retention) or **discarded** (by a restore).
3. A pure planner decides:
   - keep the newest `keep` live checkpoints the host still has, by
     `createtxg`;
   - retire the older live ones;
   - release every retired or discarded one still on the host;
   - release unpublished snapshots at least one hour old by the host's own
     clock. The 30 s bound drops a publication that runs longer, so only
     a younger one may still be published.
   - A snapshot whose guid is not the published one is left alone.
4. Retiring is journaled first: `provider.checkpoint.retired` in each
   checkpoint's own thread, in one transaction. It locks every thread that
   holds a live checkpoint on the machine, then makes the plan again from
   the journal under those locks, so a restore or another pass committed in
   between is seen. Restore refuses a retired checkpoint from then on.
5. Then the host destroys each one: op `release_checkpoint {name, id,
   guid}`. It destroys only `<pool>/machines/<name>@checkpoint-<id>`, only
   when the guid matches, with a plain `zfs destroy`, so a clone or a hold
   refuses it. An already-missing snapshot reports `released: false` and
   succeeds, so a retry is safe.

A release that fails leaves a retired snapshot on the host, and the next
pass releases it again. Replication is unaffected: it sends with `-i` from
its own `@hearth-repl-*` snapshots, so checkpoints never reach the replica
unless something was cloned from one.

Restore changes: `published()` refuses a retired checkpoint, and the
`discarded_checkpoints` it reports leaves out ones retention retired. Since
[undoable-restore](undoable-restore.md), a restore discards nothing: newer
checkpoints stay live on the kept disk, retention counts them toward `keep`
across the machine's disks, and it drops a kept disk once nothing on it that
dropping would destroy is live.

## How the runner reaches the host

The runner reaches machines only through `MachineAccess`, implemented by
`App` in `http.rs`. It gains two methods, `checkpoint_turn(turn)` and
`prune_checkpoints(machine, keep)`, which `App` implements through
`self.control`. Both have default bodies that refuse, so the test fakes that
implement the trait stay as they are. The runner gets no general host-call
path.

## Query budgets

Measured in `otel_traces` (`a_checkpointed_turn_stays_within_its_query_budget`):
a built-in turn's checkpoint step makes 13 queries, and a retention pass
that retires and releases one checkpoint makes 9. The retention pass reads
the machine's checkpoint events through the `(machine_id, machine_seq)`
index, so it scans every event of that machine's threads. No migration was
added; a partial index on the three checkpoint kinds is the fix if that
grows.

## Red proofs (`tests/mutations/`)

| Name | Guard |
| --- | --- |
| `turn-checkpoint-precedes-the-gateway` | a native turn publishes its checkpoint after the launch is recorded and before the gateway opens |
| `builtin-turn-checkpoints-before-the-model` | a built-in turn publishes its checkpoint right after `turn.started` |
| `turn-checkpoints-are-opt-in` | without `[checkpoints]`, a turn asks the host for no snapshot |
| `failed-checkpoint-is-journaled` | a refused snapshot is journaled and the turn still answers |
| `retention-keeps-the-newest` | retention retires only live checkpoints beyond `keep`, oldest first (a lib unit test of the planner) |
| `retention-spares-young-orphans` | an unpublished snapshot younger than an hour is not released (planner) |
| `retired-checkpoint-is-not-restored` | restore refuses a checkpoint retention retired |
| `failed-release-is-retried` | a retired snapshot the host failed to destroy is released by the next pass |
| `release-needs-the-published-guid` | the host destroys a checkpoint only when its guid matches (host) |

The native tests drive `drive_native` through the real scheduler up to the
gateway: a recovered `codex` turn, a `MachineAccess` that opens a real
`Control` tunnel on a running FakeSys host, and a gateway factory that
records what the journal holds when it opens and then refuses.

## Not in this plan

- Freezing the guest filesystem before the snapshot.
- A non-destructive restore (clone, promote, swap).
- Composing `NativeRuntime` in `main.rs`.
