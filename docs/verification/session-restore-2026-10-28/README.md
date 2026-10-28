# Fencing and restore — 2026-10-28

Source: `feat/zfs-session-restore`. It was written and verified on
`slice-2/control-plane` `9315209` (`933132d` feature, `50ec413` red proofs).
It was then rebased twice. Onto `2c2f8c2` (feat/boards), boards took
migration 0067. Onto `e1550ab` (feat/goal-runs), giving `626fb16` and
`0571377`, goal-runs took 0068, so this change's migration is 0069. Apart
from that number, its diff is byte-identical across both rebases (see
"After the rebases"). The design is in
[session-restore](../../plans/session-restore.md).

## macOS

Plain rustc 1.99 (no workspace wrapper), PostgreSQL 16.14, and
`HEARTH_TEST_DATABASE_ROLE=hearth_app`.

- `cargo test -p hearth-host`. Every suite passes except vsock's two
  socket-path-length tests, which fail on macOS, as before this change.
  `checkpoint` has 12 tests (7 new) and passes.
- `cargo test -p hearth-control --features synthetic-provider` passes these
  suites, 75 tests in all: `provider_native_restore` (6, new),
  `provider_native_checkpoints` (4), `provider_native_lifecycle` (6),
  `authz_table` (1), `heartbox_native` (17), `service` (14),
  `audit_atomicity` (5), `migrations` (9), `native_runtime` (8) and
  `p0_reconcile` (5).
- Strict Clippy, all targets, `-D warnings`, is clean for hearth-host and
  for hearth-control, with and without `synthetic-provider`.
- `scripts/regression-mutation-check.sh` caught all seven new defects (see
  `tests/mutations/`): restore-needs-the-published-guid,
  restore-refuses-a-disk-resized-since, fence-needs-a-confirmed-stop,
  fence-waits-for-running-turns, restore-refuses-a-discarded-checkpoint,
  refused-restore-keeps-its-fences and
  restore-tells-other-threads-on-the-machine. Each check passed on the clean
  tree, failed with its defect, and printed its expected text.

`an_interrupted_native_turn_is_fenced_restored_and_handed_back_to_its_person`
drives the real scheduler. A native session launches and publishes two
checkpoints, and its control process dies. The guest's new boot is enrolled,
and `Threads::recover` takes the run over. `reconcile_native` ends it with
`turn.failed`, leaving the session `cleanup_uncertain`. A restore to the
first checkpoint then fences the session and rolls the fake host's disk
back. It journals the discarded second checkpoint and tells the other thread
on the machine. Recovery then resumes nothing, and a new human turn opens
epoch 2. The host is hearth-host's FakeSys.

## Real ZFS (command level)

`evidence/zfs-restore-check.sh` ran on the Lima VM `heartbox01a1722f`
(OpenZFS 2.4.1, Linux 7.0.0-38) in a throwaway file-backed pool, destroyed
afterwards. Its log is `evidence/zfs-restore-check.log`. It showed:

- `zfs get -Hp -o value volsize` gives the same bytes for a snapshot as for
  its volume, and different bytes after the volume is grown.
- `zfs list -H -t snapshot,bookmark -d 1 -s createtxg -o name` lists a
  volume's snapshots and bookmarks, oldest first.
- `zfs rollback -r` to the checkpoint destroyed the newer auto snapshot, its
  bookmark and the newer checkpoint, and the volume read back the marker
  written before the checkpoint. A retry succeeded and destroyed nothing.
- With a clone of a newer snapshot, the rollback fails with "clones of
  previous snapshots exist".
- A missing snapshot reports "dataset does not exist".

The hearth-host binary itself did not run against real ZFS.

## Linux (fcnest)

The Lima VM `fcnest` runs Ubuntu 26.04 on Linux 7.0.0-38, aarch64. Its
toolroot provides rustc and cargo 1.93.1 and PostgreSQL 18.6, with
`HEARTH_TEST_DATABASE_ROLE=hearth_app`. The source was `git archive 50ec413`,
built offline with `-j2` and debuginfo off. The live hearth VM was stopped
for the run and restarted afterwards: it was down from 01:17 to 01:32 EDT,
and `/readyz` and `/healthz` then answered 200.

- `cargo test -p hearth-host --no-fail-fast`: 185 passed, 0 failed,
  0 ignored. That includes vsock's two socket-path-length tests and the
  Linux-only accounts test.
- `cargo test -p hearth-control --features synthetic-provider`: 26 passed
  across `provider_native_restore` (6), `provider_native_checkpoints` (4),
  `provider_native_lifecycle` (6), `authz_table` (1) and `migrations` (9).
- The toolroot has no Clippy, so Clippy ran on macOS only. No Firecracker
  binary is installed there, so no Firecracker guest ran.

## After the rebases

Each rebase changed only the migration number in this diff: the file name,
the `db.rs` entry and one line of the plan. Every other changed source and
test file kept the same blob, and all seven defect.patch files still apply.

On `2c2f8c2` (boards):
- macOS: strict Clippy, all targets, `-D warnings`, is clean for hearth-host
  and hearth-control, with and without `synthetic-provider`. Tests did not
  start: free disk stayed under the 4 GiB rule while another session built.
- fcnest, `git archive 298404a`, 01:48–02:03 EDT, with the live hearth VM
  stopped and then restarted (`/readyz` 200): hearth-host 185 passed,
  0 failed. hearth-control 63 passed, 0 failed: `provider_native_restore`
  (6), `provider_native_checkpoints` (4), `provider_native_lifecycle` (6),
  `authz_table` (1), `migrations` (9), `boards` (6), `heartbox_native` (17)
  and `service` (14).

On `e1550ab` (goal-runs), macOS:
- hearth-host `checkpoint`: 12 passed.
- hearth-control: 81 passed and 1 failed. The suites were
  `provider_native_restore` (6), `provider_native_checkpoints` (4),
  `provider_native_lifecycle` (6), `migrations` (9), `heartbox_native` (17),
  `service` (14), `native_runtime` (8), `p0_reconcile` (5),
  `audit_atomicity` (5), `authz_table` (1), `boards` (6) and `goal_runs`
  (6 of 7).
  - The failure is
    `goal_runs::a_review_proposes_the_next_goal_and_the_run_waits_for_a_person`.
    It is commented "Linux: the wave's exit check runs over SSH", and it
    fails on macOS because `/usr/bin/setpriv` does not exist there. This
    change touches no goal-run code.
- `scripts/regression-mutation-check.sh` caught all seven defects again.
- Strict Clippy is clean for both crates, with and without
  `synthetic-provider`.

On `e1550ab` (goal-runs), fcnest, from `git archive d64aa71`. The live hearth
VM was stopped 09:02–09:23 EDT and restarted (`/readyz` 200).
- hearth-host: 185 passed, 0 failed.
- hearth-control: 69 passed and 1 failed. The suites were
  `provider_native_restore` (6), `provider_native_checkpoints` (4),
  `provider_native_lifecycle` (6), `migrations` (9), `authz_table` (1),
  `boards` (6), `heartbox_native` (17), `service` (14) and `goal_runs`
  (6 of 7).
- The `goal_runs` failure is the same test. On Linux the run stays
  `running`/`review` where `waiting`/`decide` is expected. `e1550ab` itself,
  from `git archive` without this change, fails the same test twice in the
  same fcnest, so it predates this change.

## Not covered

- No real Firecracker guest was crashed and restored. The end-to-end test
  uses FakeSys and a composed native runtime, with no guest.
- Nothing in production publishes checkpoints yet, so restore has never run
  against a live machine.
