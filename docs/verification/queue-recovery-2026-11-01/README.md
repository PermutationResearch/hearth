# Queue recovery and launch reconciliation — Linux verification

2026-11-01. Source identity: `slice-2/control-plane` at
`66e8730e5942e8c52f42dbdadab2f06586884373`, plus **90 changed paths** in the
shared working tree (uncommitted work from two sessions). This record covers
the queue/job reconciliation and host launch-intent work; the copy includes the
latency phase-timing changes that share `host.rs`. Attribution is by content.

Copy: `/home/cno.guest/hearth-verify` in the `hearthtest` VM, made with
`git ls-files -z --cached --others --exclude-standard` from the primary
checkout at the start of this run. No commit exists for this state.

Platform: Ubuntu 26.04 LTS, kernel `7.0.0-38-generic`, aarch64, 4 vCPU,
3895 MiB, nested KVM under Lima on an Apple M4; PostgreSQL 18.6. Build:
`CARGO_TARGET_DIR=$HOME/hearth-verify-target`, `CARGO_INCREMENTAL=0`, `-j1`,
`--locked`.

## Result

**205 distinct tests passed, 2 ignored, 0 failed when the load-sensitive tests
are serialized.** In default parallel execution, 13 timing tests failed; every
one passes alone, and `optchat_journal` passes 18/18 with
`--test-threads=1`.

### Host crate — 80/80

| Target | Passed |
|---|---:|
| `accounts` | 31 |
| `jailed_launch` | 13 |
| `lifecycle_recovery` | 9 |
| `net_and_config` | 7 |
| `network_isolation` | 6 |
| `resource_presence` | 14 |

### Control crate

| Target | Passed | Failed (parallel) | Isolated / serial |
|---|---:|---:|---|
| `create_reconciliation` | 7 | 0 | — |
| `http_auth` | 9 | 0 | — |
| `job_reconciliation` | 2 | 0 | — |
| `migrations` (populated upgrade at 78) | 10 | 0 | — |
| `redaction_runs` | 10 | 0 | — |
| `eval_runs` | 14 | 0 | — |
| `machine_usage` | 16 | 2 | 2/2 passed alone |
| `optchat_journal` | 9 | 9 | 18/18 serial, 2 ignored |
| `p0_reconcile` | 8 | 0 | — |
| `people_accounts` | 20 | 0 | — |
| `routines` | 12 | 1 | passed alone |
| `teammates` | 13 | 1 | passed alone |

## Load-sensitive failures

All 13 parallel failures are timing assertions on a 4-vCPU nested host:

- `machine_usage`: `a_slow_creation_observation_does_not_hold_the_pass_forever`,
  `a_slow_host_observation_cannot_block_the_other_machine_indefinitely` —
  an 8 s outer timeout around a 5 s host-call timeout.
- `routines`: `leap_second_clock_still_records_a_started_firing_with_its_thread`.
- `teammates`: `failed_cancel_ask_audit_leaves_the_ask_queued`.
- `optchat_journal` (9): the two killed-process tests, `turn_recovery_leaves_a_background_call_to_its_own_settling`,
  the three check/memory tests, and the two measurement tests — symptoms were
  `a turn is running in this thread` (409), `telemetry lost its run lease`, and
  one `left: 2, right: 1` resume count.

Each was rerun from the built test binary with `--test-threads=1` and passed;
the whole `optchat_journal` target then passed 18/18 in 181 s. This is a test
robustness limit, not a reproduced product defect in this scope. The suite
should be run serially for these targets on a small host, or their timeouts
raised.

## Commands

```sh
cargo test -j1 --locked -p hearth-host --test resource_presence --test accounts \
  --test net_and_config --test jailed_launch --test lifecycle_recovery --test network_isolation
cargo test -j1 --locked -p hearth-control --test migrations --test create_reconciliation \
  --test job_reconciliation --test http_auth --test redaction_runs
cargo test -j1 --locked --no-fail-fast -p hearth-control --test optchat_journal \
  --test routines --test teammates --test p0_reconcile --test people_accounts --test eval_runs \
  --test machine_usage
# reproductions, from the built binaries:
optchat_journal-681639a55ad0a577 --test-threads=1
```

`HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres'` was set
for every control run. The tests create throwaway databases.

Note: on this tree `cargo` recompiles `hearth-control` on each invocation
(~12–15 min), so isolated reproductions were run from the built test binaries
directly.

## Not run

An optimized release build, a real Firecracker/ZFS host run, the live database
(migrations 79–82 were applied only in throwaway databases), browser/console
tests, and native providers. No commit, deployment, or live service change was
made. The VM copy and target are retained for a follow-up.

## Strict Clippy

The first run failed with ten denied lints, all in the new handlers:

- nine `clippy::disallowed_methods` for direct `tokio_postgres` calls in
  `http.rs` (`query_opt`, `execute`), bypassing
  `hearth_control::db::GenericClient` and its per-connection prepared-statement
  cache;
- one `clippy::collapsible_if` in `service.rs`.

Fixed in the working tree: `http.rs` imports `crate::db::GenericClient`, so the
new handlers use the cached wrapper; the `if exists { if let Err … }` in the
machine-delete path is one let-chain. `rustfmt --edition 2024` is clean.

Re-run: `cargo clippy -j1 --locked -p hearth-host -p hearth-control
--all-targets -- -D warnings` → **exit 0**, `Finished` in 3m07s.

Post-fix rerun of the affected handlers on the fixed tree: `http_auth` 9
passed, `job_reconciliation` 2 passed, 0 failed.

These two edits touch the other session's uncommitted code. They are mechanical
and required by the repository's own lint policy; the owner should include them
in whatever ref carries the recovery block.
