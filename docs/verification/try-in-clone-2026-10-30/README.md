# `try_in_clone`, slice 2 of machine-aware tools — 2026-10-30

Branch `feat/machine-aware-tools` (after slice 1). Plan:
[machine-aware-tools.md](../../plans/machine-aware-tools.md), slice 2. Host:
`hearthtest` (Lima, Ubuntu 26.04, Linux 7.0.0-28 aarch64, nested KVM),
PostgreSQL 18.6, ZFS 2.4.1, Firecracker v1.17.0.

## Tests

[`test-runs.log`](test-runs.log).

| Suite | Result |
|---|---|
| `hearth-host` (whole crate; `clone_machine` was refactored) | 223 passed, including `trial_clone` 4 |
| `hearth-control --test try_in_clone` (new) | 6 passed |
| `hearth-control --lib` 86, `machine_status` 9, `migrations` 9, `eval_configuration` 1, `tool_replay` 7 | all passed |
| `thread_tools` 40, `approval_rules` 20, `console_api` 12, `placement` 9, `machine_usage` 9, `audit_atomicity` 5, `p0_reconcile` 5 | all passed |
| `fleet_driver` 8, `heartbox_client` 14 (fixtures gained `trial_of`) | all passed |
| Console: `npm run typecheck`; `vitest run` | clean; 59 files, 499 tests |

`cargo clippy -p hearth-control -p hearth-host --all-targets -- -D warnings`:
clean after one `type_complexity` fix in the test harness and the two
fixtures. Not run: the whole `hearth-control` suite (Mac disk).

The plan's rows for this slice:

| # | Test |
|---|---|
| T4 | `a_trial_runs_the_command_in_a_copy_that_is_gone_afterwards`: output, the files it wrote, no trial row or extra machine afterwards, no `changes` recorded. Host: `a_deleted_trial_leaves_no_volume_or_snapshot_and_the_source_runs_on`. Isolation itself: the real-stack run below |
| T5 | `a_trial_cut_short_by_a_restart_is_uncertain_and_its_copy_deleted` |
| T6 | `a_trial_gets_the_filter_every_machine_gets` (host) |
| T7 | `a_team_at_its_quota_gets_no_copy` |
| T8 | `deleting_the_source_removes_its_running_trial_first` |

The control tests reach every machine through one local sshd, so a copy and
its source share a directory there. The harness's fake host now seeds account
files on a trial's disk as it does a clone's, and adds a new machine's
principals to that sshd (`FakeRpc::on_made`, `TestSshd::allower`).

## Red proofs

[`red-proofs.log`](red-proofs.log): each check passed clean, then failed with
its `tests/mutations/<name>/defect.patch`.

| Mutation | Defect | Caught by |
|---|---|---|
| `trial-copy-deleted-after-the-call` | `end_trial` skipped | "the copy is deleted" |
| `trial-files-are-not-call-changes` | the copy's files recorded as changes | the result's `changes` |
| `trial-recovery-deletes-the-copy` | recovery skips the copy | the uncertain result lacks "was deleted" |
| `source-delete-removes-trials-first` | trials not removed | the source delete fails (the foreign key refuses it, a 500) |
| `trial-reservation-checks-quota` | quota check removed from reservation | the copy is made |
| `trial-snapshot-records-crash-consistency` | no consistency on the snapshot | `None`, not `crash` |
| `trial-flushes-device-before-snapshot` | no device flush | flush not before the snapshot |
| `trial-tap-gets-the-filter` | TAP filter not installed | no `hearth_<tap>` table |

## Real stack

[`trial-real.sh`](trial-real.sh), [log](trial-real.log): this branch's
`hearth-host` (debug build) with the jailer, a fresh file-backed pool, the
Firecracker CI kernel and Ubuntu 24.04 rootfs. `alpha` runs; each of three
rounds writes and syncs `~/fresh-<round>` in `alpha`, takes `trial_clone` of
the running `alpha`, boots the copy, and writes `~/trial-file` in it.

| | Every round |
|---|---|
| `trial_clone` of the running source | ok in 0.15–0.18 s; snapshot `hearth:checkpoint-consistency=crash` |
| Copy answers SSH after the clone returned (start, boot, sshd) | 25.0–27.7 s |
| Copy holds the file synced just before the copy | yes |
| Source holds the copy's `~/trial-file` | no |
| After stop and delete | no snapshot, no volume; `alpha` still answers |

**Found and fixed here.** The first run, before the device flush, missed the
file `alpha` had synced seconds before the copy in two of three rounds: the
guest's flushed writes were still dirty in the host's page cache for
`/dev/zvol/...`, which a snapshot does not see. `trial_clone` now runs
`blockdev --flushbufs` on a running source's device before the snapshot; with
it, all three copies held the file. Checkpoints of running machines
(`Host::checkpoint`, `Consistency::Crash`) snapshot the same way without a
flush and likely share the gap; not changed or measured here.

The trial boot time (about 26 s, nested, under Mac load) is the cost the tool
description names.

## Not shown

- A trial through the whole control plane on a real host (the control tests
  use the in-process host; the real-stack run drives `hearth-host` directly).
- A second trial at once on one machine (each call makes its own `trial-<hex>`
  copy; not exercised).
- The console label in a browser (the component test covers it).
