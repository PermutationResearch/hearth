# Hearth on E2B Linux: faults found and time saved — 2026-12-23

Hearth's Linux code and tests, run on E2B sandboxes (Debian 12, x86_64, 8 CPUs,
8 GB of memory, 24 GB of disk). The tree is `fix/hearth-template-db` (pull
request 43) merged with `slice-2/control-plane`, plus this change.

**Not covered.** The sandboxes have no `/dev/kvm`, ZFS or loadable modules. No
microVM was booted, and no `scripts/smoke-*` script was run. The root-fixture
tests of `hearth-guest-session` and the tests that need a real model were
skipped as well.

## Faults fixed

| Fault | Effect | Without the fix | With it |
|---|---|---|---|
| The egress proxy and the control plane's tunnels left Nagle's algorithm on | A reply sent as two small writes waited for a delayed acknowledgement | 44.0 ms median | 1.21 ms median |
| `wait_for_tcp` slept 500 ms between tries | A guest's open port was noticed late | 279 ms mean, 293 ms median (n=40) | 45 ms mean, 6 ms median |
| `stop_group` in `hearth-render` ran `kill -KILL -<pid>` without `--` | `kill` from procps-ng 4.0.2 (Debian 12) reads that as `kill(-1)` or `kill(-7)` and signals every process the account may signal | The render tests killed the whole session | 11 of 11 pass |
| The test template's name hashed only the last migration (pull request 43) | After an edit to an earlier migration, tests ran on the old schema and passed | New test fails | New test passes |
| A template kept its name if migrating it failed (pull request 43) | Later runs copied an empty database | New test fails | New test passes |
| `migration_number_guard.py` used an f-string that only Python 3.12 parses | The guard was a syntax error on Debian 12 (3.11) | 1 of its tests fails | 8 of 8 pass |
| Three `hearth-egress` tests raced: a cleanup, the order of two log rows, a port free for UDP but not TCP | 3 of 40 runs under load failed after the first was fixed | | 200 of 200 runs pass |

- `deploy/systemd/hearth-render@.service` uses `DynamicUser`, which limits what
  the bad `kill` could reach in production. Every other `kill` of a group in the
  tree already passed `--`.
- The slowest `wait_for_tcp` cases (415 ms) remain. They are probably ARP
  retries; this was not confirmed.
- The tunnel change in `hearth-control` and `hearth-cli` uses the same setting
  as the proxy. Only the proxy was timed.
- Throughput did not change: about 17,000 plain requests a second with 32
  clients, and 11 to 12 GB/s over 8 tunnels.

## Test builds

`hearth-control` had 192 integration test binaries, and each linked the whole
control plane. They are now 8: seven groups and `otel_traces`, which installs a
process-wide exporter. Same machine, same flags as CI:

| `hearth-control` integration tests | 192 binaries | 8 binaries |
|---|---|---|
| Build | 1,213 s | 119 s |
| Size of the binaries | 13.8 GB | 1.0 GB |
| Time in tests | 445 s | 225 s |

- The old layout did not fit on the disk, so it was built in 8 batches with the
  binaries deleted between them. Cargo recompiled the library for each batch
  (the fault pull request 47 fixes), so its build figure is somewhat too high.
- **No test was lost.** The 1,442 test names of the old layout all ran in the
  new one, which adds one: `groups_cover_every_file` fails if a test file is in
  no binary or in two.
- The whole workspace then passed three times in a row: 2,783 passed, 0 failed,
  78 ignored, 214 to 219 s in tests. These runs had pull request 47 and `fsync`
  off.
- `fsync = off` on the test database cut the `hearth-control` integration run
  from 236 to 193 s. CI now sets it. It has not run on GitHub yet.
- CI also runs the egress tests that bind loopback sockets, which it skipped.

**Memory.** The new binaries are larger to compile. With 8 jobs the build peaked
at 12 GB, and in one full build on an 8 GB sandbox a compiler was killed
(signal 9), most likely for memory. Use `CARGO_BUILD_JOBS=4` on a machine like that: 72 s and 6.7 GB, against 65 s
and 10 GB with 6 jobs (dependencies already built).

Run one test with
`cargo test -p hearth-control --test it_threads -- --exact threads::<name>`.

## Mutation proofs

251 checks named an old test binary and were rewritten. On the clean tree, 247
passed at once. One had a mistake in the rewrite, now fixed. The other three
use a `lima-dev.sh` form that the sandbox's stand-in for that script lacked at first; they
passed once it had it.

27 of the rewritten proofs were then replayed with their defects: 19 were caught,
5 were among the dead proofs below, and 3 survived. Each survivor edits an earlier
migration, so the template fault above hid its defect. With that fixed, all 23
proofs that edit a migration are caught, those 3 included.

**29 proofs were dead, and are repaired.** Their `defect.patch` no longer applied
to the branch this work started from, so they protected nothing. Each now plants
its defect in today's code; no `check` or `expect` was changed by the repair. The
four console proofs and the four `hearth-host` proofs were replayed on a Mac, the
other 21 on E2B, and all 29 are caught. `scripts/mutation_patch_guard.py`, a commit
hook and a CI step, now refuses a change that stops a patch from applying:

- `agent-cancel-request-names-no-person`
- `ask-cannot-be-approved`
- `console-decision-asks-for-a-recent-sign-in`
- `console-home-form-asks-first`
- `console-question-replaces-approval`
- `console-sidebar-icons-distinct`
- `desktop-tools-only-for-machine-owner`
- `detached-bash-survives-a-restart`
- `discard-only-when-turned-on`
- `egress-host-tells-slot-up`
- `egress-only-an-admin-decides`
- `host-discard-reaches-the-vm-config`
- `inherited-selection-drops-turned-off-tools`
- `integration-run-offered-only-with-a-factory`
- `interrupted-call-replays-only-when-safe`
- `old-volumes-catch-up-before-boot`
- `otel-tool-span-records-outcome`
- `person-command-never-rerun`
- `preview-never-forwards-hearth-cookies`
- `preview-rechecks-access-per-request`
- `rules-members-cannot-add`
- `rules-recheck-at-approval`
- `skills-manage-needs-a-team-admin`
- `source-delete-removes-trials-first`
- `tool-result-nul-kept-out`
- `trial-recovery-deletes-the-copy`
- `uncertain-call-never-rerun`
- `uncertain-repeat-waits-for-a-person`
- `uncertain-wake-start-not-resent`

## Other runs

| Run | Result |
|---|---|
| 7 fuzz targets, 600 s each | No crash; 347,293 (`render_sanitize`) to 43,337,118 (`hashline`) inputs |
| `hearth-desktop` `live_desktop` on Xvnc, `--ignored` | 6 passed |
| `scripts/test_*.py` | All pass with the guard fixed; `test_gitleaks_config.py` skipped its 2 tests |
| `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check` | Clean |

## Still open

- `threads::a_live_runner_losing_ownership_cannot_publish_or_finish_replacement_work`
  failed in both runs with 32 test threads on 8 CPUs, and never with 8 or 16.
  The replaced runner's model call kept no outcome. The cause was not found: it
  may be the test's timing, or usage that is lost when a runner loses its lease.
- Two property tests, `memory_is_a_function_of_the_journal` (35 s) and
  `budget_admission_is_the_reference_model_and_its_bound_holds` (33 s), set the
  floor for how fast `it_threads` can finish.
- Until pull request 47 merges, every `cargo test` recompiles `hearth-control`
  when the console is not built (128 s here).
