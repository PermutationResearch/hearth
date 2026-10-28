# Upstream sync: agents change a fork, upstream merges in only when it is safe

**Status:** proposed 2026-10-27. Slice 1's backend was built and verified on
2026-10-27 (`b688272`, `1a7411a`; [as built](#slice-1-as-built-2026-10-27)),
including its end-to-end suite on Linux. There is no console UI yet.

**Why.** People want to change open-source software through their agents and
keep receiving upstream releases without merging by hand. Hearth has the
safe-merge half, but no way to bring upstream in:

- Guests have no outbound network ([BRIEFING](../BRIEFING.md), "guests have
  no outbound network"). An agent cannot `git fetch` upstream from inside
  its machine, even from a public repository.
- Machines hold no forge credentials, and the repository broker that would
  inject them from outside the guest is unbuilt
  ([P1.2](2026-10-18-shipping-and-overalls-gap-closure.md)).
- Nothing records that a repository follows an upstream, or which branch
  receives it.
- [Merge-back](checkpoints-and-merge-back.md) of a subagent's branch is
  proposed, not built, and leaves forges to a later Repos slice.

This plan adds the upstream half for **public upstreams over HTTPS** first,
reusing fleet integration's verify-then-publish gate. Private upstreams and
pushing to a fork wait for the repository broker.

## Rules this keeps

1. **Postgres decides.** An upstream merge happens only under a grant a
   person created, or a person's explicit one-time request. No agent, MCP
   server, routine prompt or loop can decide to merge upstream.
2. **Fetching is evidence, not a change.** A fetch records an exact upstream
   commit and moves no branch. It only adds objects and writes a ref Hearth
   owns, so it may be retried.
3. **Merging publishes nothing by itself.** The commit point is a verified
   publication against the recorded head, journaled by the control plane.
   The exit code of `git merge` is never the commit point.
4. **Uncertain stays uncertain.** A publication whose outcome is unknown is
   reconciled by observation, never replayed. This is fleet integration's
   rule, unchanged.
5. **The person's machine and account.** Merging and verification run in the
   project's existing checkout, through the same person-bound executor fleet
   integration uses. Nothing runs on the host under another UID, and no
   checkout lives on the host.

## What it reuses

| Need | Existing seam |
|---|---|
| Verify a candidate, then publish only at the recorded head | `Integrator::{prepare, verify_outcome, publish_outcome, reconcile}` and `PublicationState::{Published, AlreadyPublished, NotPublished, TargetMoved}` ([fleet/integration.rs](../../crates/hearth-control/src/fleet/integration.rs)) |
| Git with hooks, attributes, fsmonitor and system config disabled | [fleet/integration_scripts.rs](../../crates/hearth-control/src/fleet/integration_scripts.rs) (`core.hooksPath=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, …) |
| Move objects into a machine as a digest-checked bundle, quarantined before import | `receive_bundle` and the chunked upload in [fleet/worker.rs](../../crates/hearth-control/src/fleet/worker.rs) |
| Run fixed scripts in the person's machine | `HomeIntegrationExecutor` / `FencedHome` (fleet) |
| A cron schedule in an IANA zone, at most once per time, late fire after downtime | `crate::schedule::Schedule` as [routines](../../crates/hearth-control/src/threads/routines.rs) use it |
| A durable rollback point of the machine disk | ZFS session checkpoints ([threads/sessions/checkpoints.rs](../../crates/hearth-control/src/threads/sessions/checkpoints.rs), `8b78be7`) |
| Leases, epochs and settled/uncertain states | the fleet store's attempt lifecycle ([fleet/store.rs](../../crates/hearth-control/src/fleet/store.rs)) |

Approval rules ([approval-rules.md](approval-rules.md)) do not fit the
grant: a rule matches a tool and, for `bash`, a command prefix, not a
repository and branch. An *outside* tool also always waits. The grant is
therefore its own record, and the clean-merge path is a control-plane job,
not an agent tool call.

## Design

### The grant

An `upstream_grants` row says: *merge upstream `<url>` at `<ref>` into
`<project>`'s `<target_ref>`, when it merges cleanly and `<checks>` pass,
on `<schedule>`, running as `<person>`.*

- `project` names an existing configured project: a machine, a repository
  path and a target ref, as fleet's `FleetProject`
  ([fleet/runtime.rs](../../crates/hearth-control/src/fleet/runtime.rs)) does.
- `url` must be `https://`, on an operator allowlist of upstream hosts. There
  are no credentials in slice 1.
- `ref` is a branch name or a tag pattern. A tag pattern takes the highest
  matching tag by version order. Whether a tag is signed is recorded, not
  enforced, in slice 1.
- `checks` are the project's verification commands, with the same bounds
  fleet enforces (at most 16 commands, no NUL, at most 60,000 bytes in total).
- Only someone who may edit the project's machine can create a grant, and
  creation, change and revocation are audited. A grant pauses, as a routine
  does, when its person can no longer act on the machine. It never acts as
  anyone else.

"Sync now" without a grant is a person's explicit request through the
console or API. It runs the same flow once.

### One sync, step by step

Each sync is a durable `upstream_syncs` row with a lease and an epoch. Its
states are `fetching → fetched → merging → merged → verifying → verified →
publishing → published`. It ends in `published`, or settles as `up_to_date`,
`conflict`, `check_failed`, `failed` or `uncertain`.

1. **Fetch (control plane, retryable).**
   - The control plane fetches the upstream ref over HTTPS into its own
     bare mirror for that grant.
   - Bounds: depth, total bytes and wall time. Refused: submodules, LFS
     pointers and redirects off the allowlisted host.
   - It records the exact upstream commit, the bundle's SHA-256 and the
     fetch time.
   - If upstream is already contained in the target head, the sync settles
     as `up_to_date`.
2. **Deliver (bundle, quarantined).**
   - A bundle of the upstream commit, against the target head as its basis,
     is uploaded through the fleet bundle path.
   - It is imported only after its digest matches, and only into
     `refs/hearth/upstream/<grant>/<commit>`.
   - It never touches `target_ref`, any `hearth/agent-*` branch or the
     working tree.
3. **Merge (person's machine, fixed script).**
   - The script reads the target head and records it as the candidate's
     parent.
   - In a private candidate worktree it runs `git merge --no-ff --no-edit
     <upstream commit>` with the integration environment: no hooks, filters,
     attributes, fsmonitor or system or global config, and a fixed committer.
   - Any conflict settles the sync as `conflict`, with the conflicting paths
     recorded. It publishes nothing and merges nothing else.
   - Merge, not rebase: a rebase would rewrite commits people and agents
     already built on.
4. **Verify.** `verify_outcome` runs the grant's checks on the candidate. A
   rejection settles as `check_failed` and keeps the log and its receipt.
5. **Publish (commit point).**
   - `publish_outcome` publishes only if `target_ref` still equals the
     recorded parent.
   - `TargetMoved` (an agent or person published meanwhile) re-prepares from
     the new head. The merge and verification are redone, at most three
     times, as fleet does.
   - A lost reply is reconciled by `reconcile`, never by publishing again.
6. **Checkpoint.**
   - After `published`, take a ZFS checkpoint of the project machine's disk
     and journal its identity next to the upstream commit and the publication.
   - Whether session checkpoints apply to a project's home machine as they
     do to a session machine is the first thing to confirm in step 2 of the
     slice below.

An agent never runs steps 1–6. A conflict can later *start* a thread (see
[Later](#later)), whose resolution is an ordinary agent change that still
goes through verification and the thread's mode.

### What it refuses

- A scheduled sync with no active grant: it records `skipped: no grant` and
  fetches nothing.
- Fetching into, or moving, any ref other than `refs/hearth/upstream/…`.
- Publishing a candidate that was not verified, or whose parent is no longer
  the target head.
- Replaying a publication whose outcome is uncertain.
- Running repository hooks, filters or attribute drivers during merge or
  verification.
- Upstream URLs that are not HTTPS on the allowlist, credentials in URLs,
  submodules and LFS.

## Slice 1: public upstreams

1. **Schema.** `upstream_grants` and `upstream_syncs`, plus their audit
   events.
   - Choose migration numbers after inspecting the current set (`0064` is
     the latest at `8b78be7`), as `migration_number_guard.py` requires.
   - Guarded tables follow `ledger_column_guard.py`.
2. **Read the seams.**
   - Confirm `FleetProject` can describe a grant's project without a fleet
     run.
   - Confirm the home executor can be used outside a fleet attempt.
   - Confirm ZFS checkpoints apply to a project's home machine. If they
     don't, step 6 becomes "record the published commit" and the checkpoint
     moves to a later slice.
3. **Control-plane fetcher.**
   - Uses system git, an HTTPS-only transport and the bounds above.
   - Mirrors live under the control plane's state directory, one per grant.
   - Fixture: a local HTTPS git server with an allowlisted and a refused
     host, a redirect, a submodule, and an oversized history.
4. **Delivery and merge scripts.** Add them beside `integration_scripts.rs`,
   sharing its environment block.
5. **Supervisor.**
   - It claims due syncs under a lease, at most one per grant, and skips a
     firing while the previous sync still runs.
   - Missed times fire once, late.
   - It joins its work on shutdown and keeps uncertainty on restart.
6. **API and console.** Create, pause or revoke a grant, list syncs with
   their state and evidence, and "Sync now". A grant names its person, and
   the console shows who it runs as.
7. **Tests through public seams.**
   - Clean merge, then publish.
   - `up_to_date`.
   - Conflict publishes nothing.
   - Failing checks publish nothing and keep the log.
   - The target moves between verification and publication: re-prepare,
     then publish.
   - Lost publication reply: reconcile, without a second merge.
   - Fetch failure, then a retry.
   - Revoked grant mid-sync: the sync settles and nothing publishes.
   - Lease expiry and restart.
   - These run where `flock` exists: fleet integration scripts need Linux,
     so `fleet_*` and these suites run in a Linux VM. The macOS runs of
     2026-10-27 showed those suites fail there identically on the base
     commit.
8. **Red proofs** under `tests/mutations/`. Each must turn a test red, and
   `scripts/regression-mutation-check.sh` replays them:
   - `upstream-sync-requires-grant`: drop the grant check; a scheduled sync
     merges.
   - `upstream-fetch-moves-no-branch`: let the fetch update `target_ref`;
     the "fetch is evidence" test fails.
   - `upstream-publish-at-recorded-head`: publish without the parent check;
     the moved-target test overwrites the new head.
   - `upstream-uncertain-not-replayed`: replay after a lost reply; a second
     merge commit appears.
   - `upstream-conflict-publishes-nothing`: publish a conflicted candidate.
   - `upstream-merge-runs-no-hooks`: run the merge without the integration
     environment; a fixture hook fires.

**Done when** a public fixture upstream with a new tag, a grant and a fork
carrying agent commits goes through a scheduled sync on Linux:
fetch → merge → checks → publish → checkpoint. The journal must show the
grant, upstream commit, parent, candidate, verification receipt and
publication. Every red proof must fail with its guard removed.

## Slice 1 as built, 2026-10-27

The code is in `crates/hearth-control/src/upstream/` and migration 66.

### Where it departs from the design above

- **The grant binds an existing home thread.**
  - It names a thread its person started on the project's machine; the
    thread's working directory is the repository.
  - Merging and checks run through that thread's person-bound
    `HomeIntegrationExecutor`, as fleet's coordinator thread does.
  - There is no separate project record.
- **An upstream commit is a fleet `Proposal`.**
  - `base` is the grant's basis, `head` is the upstream commit, and the
    scope is `*`.
  - `receive_bundle`, `prepare`, `verify_outcome`, `publish_outcome` and
    `reconcile` are reused unchanged.
  - Two additive methods were needed: `prepare_with_message`, so the merge
    commit names its upstream, and `contains`, to settle `up_to_date`.
- **No ZFS checkpoint.** Session checkpoints apply to session machines, not
  to a project's home machine, so step 6 records the published commit and
  the checkpoint is left to a later slice.
- **`skipped` is a settled state** for a scheduled time that comes due while
  the grant's previous sync still runs.
- **A sync's lease is 75 minutes.** That covers its checks (at most an hour)
  plus fetching, delivery and publication.
  - An expired lease settles a publishing sync as `uncertain` and every
    other state as `failed`.
  - A later sync starts from the observed head. `contains` makes an upstream
    that was in fact published settle as `up_to_date`, so nothing is merged
    twice.
- **Observe before publishing** (`1a7411a`). Fleet's publication script never
  reports `target_moved`; it refuses a moved branch before its intent with
  exit 60. As fleet's worker does, the driver reconciles before it publishes:
  - a moved branch is prepared again from its new head;
  - an observed publication settles as `published`;
  - a branch that moves in the window between observing and publishing
    still publishes nothing (`failed`), and the next sync retries.

  The first Linux run caught this: the moved-branch case settled `failed`.

### Verified (macOS, plain rustc, PostgreSQL 16)

- `cargo clippy -p hearth-control --all-targets -- -D warnings` passes.
- The following pass:

  | Suite | Passed |
  |---|---|
  | `upstream_store` | 11 |
  | `migrations` | 9 |
  | `runtime_role` | 3 |
  | `heartbox_migration` | 2 |
  | `heartbox_sessions_migration` | 2 |

- The two heartbox suites now derive their forward migration list from the
  registry. They had failed since migration 64.

### Verified (Linux: fcnest, Ubuntu 26.04.1, rustc 1.93.1, PostgreSQL 18.6)

The run was on 2026-10-27, with the live `hearth` VM stopped so that only one
VM used the LaCie drive.

- `tests/upstream_driver.rs` passes 7 of 7. It is `#![cfg(target_os =
  "linux")]`, because fleet integration's scripts need GNU `du -sb` and
  `flock`. The cases are:
  - a clean merge;
  - already contained;
  - a conflict;
  - failing checks;
  - a branch that moves during the checks;
  - a lost publication reply;
  - a grant revoked mid-sync.
- `upstream_store` also passes 11 of 11 on Linux.
- The fleet suites macOS cannot run all pass, which covers the additive
  `prepare_with_message`/`contains` change and the Clippy fixes of
  `3b60468`:

  | Suite | Passed |
  |---|---|
  | `fleet_integration` | 26 |
  | `fleet_driver` | 8 |
  | `fleet_failures` | 7 |
  | `fleet_worker` | 9 |
  | `thread_fleet` | 5 |

- Each red proof in `tests/mutations/` failed its guarding test with output
  matching its `expect`:

  | Proof | Platform |
  |---|---|
  | `upstream-sync-requires-grant` | macOS |
  | `upstream-fetch-moves-no-branch` | macOS |
  | `upstream-conflict-publishes-nothing` | Linux |
  | `upstream-moved-head-is-merged-again` | Linux |

### Not yet verified

- `upstream-uncertain-not-replayed` was not written. Fleet's publication
  script is idempotent once the candidate is published, so a blind replay
  after a lost reply is harmless in this fixture. A meaningful proof needs
  a reply lost *before* the script ran.
- There is no console page yet. The API is:
  - `POST/GET /api/v1/threads/{id}/upstream-grants`
  - `POST /api/v1/upstream-grants/{id}/revoke`
  - `POST /api/v1/upstream-grants/{id}/sync`
  - `GET /api/v1/upstream-grants/{id}/syncs`
- **Configuration:** add `[upstream] hosts = ["github.com"]` to the
  control-plane config. Upstream sync stays off without it.

## Later

- **Private upstreams and forks** through the repository broker (P1.2).
  Credentials stay outside the guest, and pushing to a fork is a journaled,
  uncertain-call-safe publication of its own.
- **Review mode.** Publish to a review branch and wait for a person instead
  of merging into `target_ref`. This is a per-grant choice.
- **Agent-assisted conflicts.** A `conflict` may start a thread, as the
  grant's person, with the conflicting paths and both sides. Its result is
  an ordinary change that needs verification and the thread's mode, and the
  grant never auto-approves it.
- **Signed-tag enforcement**, and release-note summaries per sync.

## Open decisions

1. **Where a clean sync goes:** straight into `target_ref` (automatic), or
   into a review branch (review mode) by default.
2. **Who may create grants:** anyone who may edit the machine, or only team
   owners and admins.
3. **Who owns the upstream host allowlist:** operator configuration, team
   configuration, or both.
