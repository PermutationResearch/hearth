# GitHub Actions runner: decision log

What was decided while building [the plan](../plans/github-actions-runner.md),
and what evidence each decision has. Most recent last. "Not run" means exactly
that: the code exists and the check has not happened.

## 2026-11-04

**The ledger is one JSON row per scale set, plus one row per finished job.** The
plan had tables per runner and job. A single row commits atomically with the jobs
it finished, and the logic stays a pure function that tests can replay without
Postgres. Cost: the console reads JSON, and no SQL can query a live job.

**The logic lives in `hearth-actions`, not `hearth-control`.** Building
`hearth-control`'s tests has reached 8.4 GiB here and took `/` to 253 MiB free
through swap on 2026-11-04. The two crates' tests build in under a minute.

**A finished job is remembered for a day.** A new session can redeliver a message
about a job already recorded. Without this its usage would be counted twice. Found
while writing the crash test, before any code ran.

**A runner's spare time counts from registration, not reservation.** Found by the
first test run: a runner was removed as idle while it had only just come up.

**The registration arrives on its own vsock port (7701), not over SSH.** The guest
accepts one registration per boot, and reaches no other port. SSH would have
needed a person's account and certificate for a machine no person uses, and root's
host key forces a power-off by design.

**The gate is outside the Cargo workspace.** It goes into the guest image, so it
has its own short lock (27 packages, most of them test-only) and the image build
never resolves the workspace's.

**The CI image is NixOS for now (O-2 still open).** The owner's text says Nix, and
it can be evaluated here. GitHub does not list NixOS as supported, and
`actions/setup-python` says it may not work on unlisted distributions. `nix-ld` is
on for prebuilt binaries, which is not proof they run. Revisit at piece 2's first
real job.

**CI egress is a class chosen by image name, and only the runner may use a `ci-`
image.** The runner needs `*.blob.core.windows.net`, which on the host-wide list
would open every Azure storage account to every agent machine. A class's list is
the operator's alone, and names approved for ordinary machines do not apply.
`create_machine` refuses a `ci-` image for anyone else. A machine with no recorded
image gets the ordinary lists, the narrow side to fail on. Cloning a CI machine is
not blocked yet.

**Repository scope only, for now (O-3 still open).** The job gate needs the
repository id, which an organization scale set does not give per job.

**The dependency cache keeps one seed machine per scale set, off by default.** Only
a successful `push` to the repository's default branch may write it, and later jobs
clone it. Every later job, pull requests included, can read what that job left on
disk, which is why it is off unless asked for. The plan had called this a later
decision; the owner's goal asked for it, so it exists and stays opt-in.

**Stacking.** `feat/actions-runner` sits on `fix/egress-one-name`, then
`feat/hosting-routes`, `feat/mcp-cards` and `feat/router-workers`. All are local and
unpushed. Migrations 0092 to 0094 are unreconciled with other branches.

**A security review on 2026-11-04 found what 25 caught proofs and every test had
missed**, so nothing here should be trusted because its tests pass. Fixed since:

- Seed poisoning: a branch named `x@refs/heads/main` passed a suffix match, and a
  reusable workflow's ref can name another branch than the push. Now the ref is
  compared whole, must be this repository's, and GitHub confirms the run.
- A published app could set cookies the console reads. `Domain` is stripped and
  Hearth's names dropped, but JavaScript in an app can still set them, so the apps'
  domain may no longer share a parent with the console. **An operator must use a
  separate domain**, as github.io is to github.com.
- `publish_port` put a 7-day link secret in its result, and every tool result is
  journaled. A person now mints a link from the machine's page.
- A guest's own poweroff was never seen, because `machines.state` is written only on
  operations, and the fake hid it. `ci_list` now asks the host each pass.
- The session advisory lock stayed on a pooled connection; registration could hang
  the loop; labels `x` and `x-large` destroyed each other's machines; a person could
  clone a CI machine and get its egress class; an egress class could name any image;
  a captured webhook body could be replayed under a new delivery id; any team's Router
  could hear the configured repository; a link gave an open redirect.

Knowingly left open:

- A long boot blocks that scale set's loop for up to 2 minutes (R-9 is unaffected).
- Published apps have their own connection pool, but no cap per route, so one busy app
  can starve other apps, though no longer previews.
- The job can read the runner's environment. By then the registration is spent.
- Pooled connections survive an owner's removal until they idle out (60 s).
- `?k=` links live 7 days for a person, and revoking one means revoking the route.

**A merged candidate exists: `feat/integration-candidate`,** `feat/router-workers`
merged with `codex/hearth-combined`, per `docs/operations/source-integration.md`.
Both sides were kept in all ten conflicts. The migrations do not collide: 0079 to 0086
come from that branch and 0089 to 0094 from this stack. On it, natively: `ci`, `mcp`,
`router`, `hosting`, `github_issue_trigger`, `app_ingest`, `improvement`, `previews`,
`teammates`, `service`, `web_auth` and `egress_allow` pass, as do the console's `tsc`
and 568 vitest. Strict clippy stops at two findings in `github_issue_event.rs` and
`improvement.rs`, which came from that branch. Red proofs were not replayed on the
candidate. Nothing of it has run on Linux or a real host.

**A full run of the candidate, at 89ba8a6f, stopped part way.** Natively on macOS with
a private Postgres 16, strict clippy passed. 107 of the 187 `hearth-control` test files
started before a LaCie volume dropped and the run's guard stopped it: 80 passed, 26 failed,
and `p0_auth` passed its 4 tests before the stop cut it off. The other 80 files and the red
proofs on the merged tree did not run. The candidate is pushed as draft PR #13.

Of the 26, three are fixed on `fix/candidate-three-failures`: `authz_table` had no row
for `ManageEgress`, `eval_runs` saw the Router's tools in its baseline digest, and
`heartbox_review` asserted that upgrading from 61 applies only `[62]`. `ahp` and
`note_proposals` pass without `HEARTH_TEST_DATABASE_ROLE`, and `fleet_diagnostics` and
`fleet_retention` pass with `TMPDIR` off `/var`. Sixteen others show macOS causes in
their logs (`setpriv`, `setsid`, BSD `stat`, exit 127, no `python3`) and need a Linux run
to confirm. `fleet_integration` and `fleet_failures` also look macOS-only: all 27 failures
log `ulimit: virtual memory: cannot modify limit`, from `ulimit -v` in
`fleet/integration_scripts.rs`, and macOS's bash refuses that command. `fleet_driver`
logs `flock: command not found` and an exit 127, and its scripts use `flock`, which this
Mac lacks, but not every one of its 7 failures is traced to that. All 19 pass on Linux
(below).

**The remaining 81 files then ran on macOS at e611f3c6.** 66 passed and 15 failed, and all
35 red proofs were caught on the merged tree. No guard fired. 20 files across the two macOS
runs executed no tests at all, so they said nothing there.

**All 187 files then ran on Linux at e611f3c6, and 186 pass.** This was in `fcnest`:
Ubuntu 24.04 aarch64, rustc 1.99.1, Postgres 16, one build job, no root. Totals: 1,436
passed, 1 failed, 24 ignored. It took three passes, because two gaps were in how I ran it:

- First pass, no database role: 179 files exited 0 and 8 failed. Twelve of the 179 compiled
  to nothing, because their first line is `#![cfg(feature = "synthetic-provider")]`, so
  their exit 0 was no evidence. The macOS runs missed the same 12.
- Seven of the 8 failures needed the `hearth_app` role, which that Postgres lacks:
  `heartbox_review`, `pact_gateway`, `boards`, `commerce_ledger`, `runtime_role`,
  `wallet_links`, `workspace_reviews`. All 7 pass on a private cluster with the role and
  `HEARTH_TEST_DATABASE_ROLE=hearth_app`.
- The 12 gated files pass with `--features synthetic-provider`: 114 passed, 1 ignored.

Every macOS failure I had put down to the platform passes on Linux. So do the four whose
cause was unclear there (`subagent_wakes`, `terminal`, `thread_fleet`, `worktree_removal`).
Why those four failed on macOS is still not established.

What this does not cover:

- `purchase_gateway_e2e` is the one failure. It stops at its first line for want of
  `HEARTH_TEST_NODE` (Node 24 or newer) and the payment adapters' dependencies, so its
  payment path has not run on the candidate anywhere.
- Seven files hold only ignored tests and ran nothing: `eval_real_model`,
  `p0_tunnel_revoke`, `real_code_tools`, `real_heartbox_fleet`, `real_model_journey`,
  `real_workbench`, `render_samples`.
- The red proofs were not replayed on Linux. `hearth-control`'s unit tests and the other
  crates were not run there either.
- `fcnest` was not used as a host: no Firecracker, ZFS or egress enforcement ran.

## Evidence

| Check | State |
| --- | --- |
| `hearth-actions`: 77 tests, natively at `feat/router-workers` | Passed |
| `hearth-ci-gate`: 10 tests | Passed |
| 33 red proofs, replayed natively | All caught |
| Rust client's requests match the Go client's (21 exchanges, stand-in) | Passed |
| `cargo check` of `hearth-egress`, `hearth-host`, `hearth-control` with all slices stacked | Passed |
| `hearth-control` unit tests of the new modules (22, private Postgres) | Passed |
| `hearth-control` integration tests `ci` 6, `hosting` 8 (real sshd), `mcp` 6, `router` 8 | Passed natively |
| Regression: `previews` 8, `teammates` 14, `service` 14, `web_auth` 10, `egress_*` 34 | Passed on the fixed code. The other ~170 test files were not run |
| `thread_tools` | On macOS 23 of 41 fail, most showing `/usr/bin/setpriv` missing. On Linux all 41 pass |
| Console: `tsc`, 547 vitest | Passed on the fixed code. The new components have no tests of their own |
| Strict clippy on `hearth-control`, `hearth-egress`, `hearth-actions`, `hearth-ci-gate` | Passed on the fixed code |
| Candidate, all 187 `hearth-control` test files, macOS | 107 started at 89ba8a6f: 80 passed, 26 failed, 1 cut off by the guard. The other 80 at e611f3c6 (`p0_auth` included, so 81 run): 66 passed, 15 failed |
| Candidate, all 187 `hearth-control` test files, Linux at e611f3c6 | 186 pass: 1,436 tests passed, 24 ignored. `purchase_gateway_e2e` fails for want of Node 24 and adapter dependencies. Seven of the 186 hold only ignored tests |
| `authz_table` 1, `eval_runs` 14, `heartbox_review` 24 on `fix/candidate-three-failures` | Passed natively. 2 `heartbox_review` tests are ignored: they need a matching CLI binary |
| Red proofs on the merged tree | All 35 caught natively (33 older plus `eval-router-tools-stay-out`, `authz-egress-needs-instance-admin`). Not replayed on Linux |
| A real job through GitHub | Not run: needs the owner's App |
| CI image | `nix eval` checks pass, derivation resolves; not built or booted |
| A job in a real machine, isolation workflow, egress classes on a host | Not run: needs root on Linux KVM |
| Slice 4b through a real GitHub webhook | Not run: signed bodies in tests only |
| Watchdog's nudge reaching a model on a really stalled thread | Not run: a held turn refuses the message |
| Slice 3 in a real MCP client | Not run |
| Published-app guards, `fix/published-app-guards`, natively | `hosting` 12, `mcp` 6, `previews` 8, `tunnel` 7, `ci` 6, `router` 8, `multi_instance` 5, `people_accounts` 20, `guest_route` 2, `web_auth` 10, `audit_atomicity` 5, library 127 passed. Strict clippy on `hearth-control` passed; a seeded `eq_op` failed it. 4 new red proofs caught natively, not replayed on Linux. `terminal` 2 fail with `No such file or directory`, and fail the same way at 5766560a. The other test files and Linux were not run |

## Published apps and anonymous visitors, 2026-11-04

A read-only review of #13 at 5766560a found three defects where published apps meet
code written for signed-in people. All three are fixed on `fix/published-app-guards`.

- **A visit no longer starts a machine.** It used to, as the route's owner. That undid
  the owner's stop, and a failed start quarantined the machine's accounts until the
  owner reprovisioned. A visitor to a machine that is not running now gets a 503 with
  `Retry-After`.

  **This changes what an app does: one whose machine stopped for idleness stays down
  until a person starts it.** While visits keep coming, the machine stays up, as before.
  Waking for visitors would have to answer what a failed start does to the accounts, so
  it is the owner's call and is not built here. Signed-in previews still wake.
- **New upstream connections have a budget.** 30 a minute per app and 120 per instance
  by default, with a minute's worth available at once. `[hosting]
  new_connections_per_minute` sets the per-app figure, and the instance gets four times
  it. Past it, a visitor gets the same 503, before anything calls the host or writes.
  Pooled requests are not counted; a WebSocket is one connection.

  **This bounds the rows, it does not make them few.** Each connection writes three
  permanent rows, so at the defaults sustained abuse can still write about 130,000 a day
  per app and 520,000 per instance. The numbers are a judgement, not a measurement.
  Sharing one certificate per app within its validity would remove most of these rows
  and has not been tried. The budget is per process, so several instances each get
  their own. Certificates now carry `published=` and the tunnel's audit row says
  `"for": "published_app"`, because the chain names the owner, who did not ask.
- **MCP's status card follows the page's rule for links.** It minted a link capability
  for anyone who may view the machine. Now only the route's owner, or someone who may
  log in, gets one; the card still shows for everyone else, without the link. A viewer's
  call writes a denied audit row, as the checkpoint check beside it already does. The
  tool is still annotated read-only although a permitted call writes a row in
  `hosting_links`, and minting still writes no audit row.
