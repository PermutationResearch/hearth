# The machine reach's query budget (2026-10-28)

`otel_traces::reaching_a_machine_stays_within_its_query_budget` had failed on
slice-2 since 10-25. A reach that woke the machine made 34 queries against a
budget of 33. The budget, `[33, 25]`, is from `b300091`
([2026-10-22 record](../machine-reach-queries-2026-10-22/README.md)), and the
counts were exact then. That failure hid a second one: the test stops at the
first reach, so it never compared the running machine's reach (28) with its
budget of 25.

The owner chose this fix: read both Heartbox bindings in one statement, and set
the budget to `[33, 27]`, with the reasons in its comment.

## Where the queries went

Every query below was read from the reach spans (`db.query.text`), in order, in
`fcnest`. "Before" is `c013de2`'s code path: the fix with
`reach-reads-heartbox-bindings-once`'s defect applied, which restores it
exactly. Listings: [evidence/runs.log](evidence/runs.log) (step D) and
[evidence/fix-listing.log](evidence/fix-listing.log).

| Step | 10-22 | Before | After | Changed by |
|---|---:|---:|---:|---|
| A fleet worker's thread is refused (`fleet_command`) | | 1 | 1 | `ecda44b` (10-25) |
| The run still holds its lease (`lock`) | 4 | 4 | 4 | |
| The thread's team and machine names | 1 | 1 | 1 | |
| `machine_for` in `open_tunnel` | 1 | 1 | 1 | |
| Is the machine a cancelled Heartbox: standalone session, fleet environment | | 2 | 1 | `d5d6a58`, `3d2606e` (10-25); one statement here |
| The tunnel: activity lease, wake guard, host's view, the person's live account, last activity, audit | 7 | 8 | 8 | `4a4a029` (10-23) added the live-account check |
| Waking only: the start, its accounts, the host's reply written back, its audit row | 8 | 6 | 6 | `4a4a029` |
| `machine_for` in `issue_certificate` | 1 | 1 | 1 | |
| The person's login, live account, email | 2 | 1 | 1 | `4a4a029` |
| The certificate and its audit row | 4 | 4 | 4 | |
| The run still holds its lease and was not cancelled | 5 | 5 | 5 | |
| **A running machine** | **25** | **28** | **27** | |
| **A machine the reach wakes** | **33** | **34** | **33** | |

The commit attributions come from the code history (`git log -S`). They were
not measured at those commits.

## What changed

- `Control::require_heartbox_machine_current` runs on every start and every
  tunnel, for every machine. It read the standalone session
  (`SELECT * FROM heartbox_sessions WHERE id=$1`) and then the fleet
  environment's epoch, so an ordinary machine made two lookups that found
  nothing. Both epochs now come from one statement, with one scalar subquery
  each. The decisions and their order are unchanged:
  - a standalone session is checked first (`HeartboxStore::require_current`);
  - then a fleet environment (`fleet::heartbox::require_current`);
  - otherwise the machine is ordinary.

  The lookup connection is still released before either check.
- `REACH_QUERIES` is `[33, 27]`. Its comment names the two guards a reach
  makes since 10-22: refusing a fleet worker's thread, and refusing a
  cancelled Heartbox.

## Runs (fcnest)

Ubuntu 26.04 in `fcnest` (aarch64), with rustc and cargo 1.93.1 and
PostgreSQL 18.6 from the toolroot, and `HEARTH_TEST_DATABASE_ROLE=hearth_app`.
The source was the worktree's files (`fix/reach-query-budget` before its
commit; the same content as the commit), built `--offline -j 1` in the test
profile with debuginfo off. Scripts: [evidence/reach.sh](evidence/reach.sh)
and [evidence/runs.sh](evidence/runs.sh).

| Run | Result |
|---|---|
| The fix, listing patch ([evidence/diag.patch](evidence/diag.patch)) | 33 queries for the wake, 27 for the running reach |
| The fix's defect applied, listing patch | 34 and 28 |
| `reaching_a_machine_stays_within_its_query_budget`, the fix | passed |
| The same, `reach-reads-heartbox-bindings-once` defect | failed: "made 34 queries (budget 33)" |
| The same, `reach-stays-within-its-query-budget` defect | failed: "made 37 queries (budget 33)" |
| `heartbox_native` | 17 passed, among them `ordinary_start_cannot_revive_a_cancelled_native_worker` and `ordinary_tunnel_cannot_wake_a_cancelled_native_worker` (the fleet branch) |
| `heartbox_runtime` | 18 passed, among them `ordinary_machine_routes_cannot_revive_uncertain_or_destroying_sessions` (the standalone branch). 2 were ignored: they need `HEARTH_TEST_CLI_BIN` |
| `otel_traces` | 6 passed |

Both defects failed with output matching their `expect` (`\(budget 33\)`), and
the clean tree passed the same selector.

## Deviations and gaps

- The mutation `check` scripts run `scripts/lima-dev.sh` with the release
  profile (hearth-control at opt-level 0). This fcnest has no
  `~/.cargo/env` or Postgres of its own, so they were replayed with the same
  selector and `expect`, through the toolroot's cargo in the test profile.
  `scripts/regression-mutation-check.sh` itself did not run.
- No Clippy. The toolroot has none, and the guest's other toolchain lacks the
  component. The Mac had about 4 GiB free, too little for a build.
- The tests ran on the worktree's files. The commit holds the same content
  (the shipped `heartbox.rs` and `otel_traces.rs` were compared with the
  worktree's afterwards).
- Not run: the rest of hearth-control's suites, hearth-host, and the console.
  Nothing is deployed.
