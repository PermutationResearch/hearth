# Live machine usage and build skew (2026-10-21)

**Plan:** [live machine usage](../../plans/live-machine-usage.md).

**What was built:**

- **The host: `{"op":"usage"}`** (`hearth-host`, `host/usage.rs`). For each
  machine it reports the VMM's CPU time, its start and its resident memory
  (from `/proc/<pid>/stat` and `/status`, through `Sys::process_usage`) and
  its volume's written space (one `zfs get -r used`), with the host's build
  and its clock. Counters only: the host keeps nothing between calls.
  - A process that cannot be read gives no figures, never zeros.
  - Operations without fields (`list`, `images`, `info`, `usage`) are now
    empty structs. As unit variants, serde accepted unknown fields on them
    despite `deny_unknown_fields`.
- **The control plane: a sampler** (`service/usage.rs`, migration 40).
  - A loop in `serve` claims each due host with an `UPDATE` of
    `hosts.usage_sampled_at`, so instances never ask a host twice in an
    interval.
  - It stores one `machine_usage` row per machine: the counters, a CPU rate
    from two readings of the same process (none after a restart or on a first
    reading), and the last 40 rates.
  - The host's build is kept in `hosts.build`.
- **`GET /api/v1/teams/{team}/usage`:** the machines the caller may see (it
  goes through the machine list's authorization), with figures only from a
  sample less than three intervals old, and the host build as `same`,
  `different` or `unknown`.
- **Build identity:** `hearth_control::BUILD` and `hearth_host::BUILD` from
  `HEARTH_BUILD` at compile time; `scripts/lima-dev.sh` sets it to the commit,
  plus `-dirty`.
- **The console:**
  - the Machines page and the machine page show CPU with a sparkline of
    recent readings (hover for each), memory held and disk written with a
    meter against the allocation;
  - the list counts machines on a host running another build;
  - the machine page says when the figures were measured and how its host's
    build compares;
  - without a fresh sample, or without the route, the tiles show the
    allocation.

**Found while building:**

- **Unit variants accepted unknown fields.** `{"op":"info","machines":[…]}`
  was answered as if the field were not there. Fixed for every operation
  without fields; the `usage-ignores-unknown-fields` red proof holds it.
- **The restart check had no test of its own.** Both restart cases in the
  first test also had the counter fall, which the "counter fell" check
  already refuses. A case where the new process's counter is already higher
  now covers it (`restart-read-as-rate`).

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh`, against
PostgreSQL 16.15 in the VM.

| Run | Result |
|---|---|
| `cargo test -p hearth-control --no-fail-fast` | 91 suites: 489 passed, 0 failed, 5 ignored |
| The same, as `hearth_app` | 91 suites: 489 passed, 0 failed, 5 ignored |
| `cargo test -p hearth-host --no-fail-fast` | 20 suites: 140 passed, 0 failed |
| Console `npm run typecheck` | passed |
| Console `npm test` | 29 files: 225 passed, 0 failed |

The first `hearth-control` run predates the added restart case; the
`hearth_app` run includes it. Neither printed a "never executed" line.
After these runs and the red proofs, the commit hook's rustfmt reformatted
four new files (`service/usage.rs`, `host/usage.rs` and both usage tests);
its changes are formatting only.

**`crates/hearth-control/tests/machine_usage.rs`** (7 tests): rates from two
readings and none otherwise, the 40-reading history, build comparison, a
host's counters stored and turned into rates across a restart and a stop, two
instances asking a host once, stale samples showing no figures and only
viewers seeing machines, and the host's build kept and compared.

**`crates/hearth-host/tests/usage.rs`** (6 tests): a running and a stopped
machine, an unreadable process, a host without machines asking `zfs` nothing,
the RPC refusing unknown fields for every operation without fields, `/proc`
parsing with parentheses in the command name, and `zfs` lines that do not
parse.

**`web/console/tests/machine-usage.test.tsx`** (9 tests) and
`format.test.ts` (2 new): the tiles running, stopped, stale and on a first
reading, the sparkline's hover, the list's build count and summary, a control
plane without the route, and the machine page's measured time and host build.

**In a browser.** jsdom does not load the stylesheet, so the tiles were
rendered from fixtures by the console's own Vite in fcnest and looked at in a
real browser: 1280 px in the light scheme and 375 px in the dark one, the
cards compact and full, the hover tooltip near both edges, and no sideways
scroll at 375 px. The preview page was never committed. The Playwright smoke
with axe against the whole stack did not run: it needs a release build, and
the Mac had about 2 GB free.

## Red proofs

Each mutant was applied in the VM copy, the named test run, and the file put
back (`run_mutants.py`, `mutants.py`); logs are in `mutant-logs/`.

| Mutant | What it breaks | Caught by | Result |
|---|---|---|---|
| `rate-from-one-reading` | a first reading gives a rate against zero | `a_rate_needs_two_readings…` ("a first reading": `Some(0)`, not `None`) | red |
| `restart-read-as-rate` | a restarted VMM's counter is compared with the old process's | the same test, at the added case ("…already past the old one's") | red |
| `history-unbounded` | the 40-reading cut is dropped | `a_machine_keeps_its_newest_forty_readings` (45, not 40) | red |
| `every-instance-samples` | the claim matches every host, due or not | `two_instances_ask_a_host_once_per_interval` (2 asks, not 1) | red |
| `unknown-counted-as-same` | an `unknown` build is compared like a real one | `builds_compare_as_same_different_or_unknown` | red |
| `stale-figures-shown` | figures from an old sample are returned | `an_old_sample_shows_no_figures_and_only_viewers_see_any` | red |
| `usage-ignores-unknown-fields` | `usage` as a unit variant again | `the_rpc_reports_usage_and_refuses_unknown_fields` (`hearth-host`) | red |
| `console-shows-stale-figures` | the tiles use a stale sample | vitest "never shows a stale figure", and the machine page's "no recent sample" test | red |

**The runner.** `run_mutants.py` is the thread-search one, plus one change:
it strips ANSI colour codes from a log before matching. vitest coloured its
output into the pipe, so the first run of `console-shows-stale-figures`
failed the test but did not match "× never shows a stale figure"; the
re-run with plain text matched. `mutants.json` holds the eight final
results.

**Not proven red:** the host's check that the pid still belongs to the
machine before reading `/proc` (a race between listing and reading that the
fake host cannot stage), and the API's authorization, which `team_usage`
takes from `list_machines` rather than repeating.
