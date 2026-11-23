# Hearth as a GitHub Actions runner

**Status:** proposed, 2026-11-04, and being built. The owner approved piece 0 and
then asked for all pieces. O-1 stays open until piece 0's real job. What has run
and what has not is in [the decision log](../decisions/github-actions-runner.md),
which is the place to look before believing any "done" here. This is slice 5 from
the owner's 2026-11-03 plan. `docs/BRIEFING.md` and `docs/DESIGN.md` still call
slice 5 "repos and sharing"; reconcile them when this plan is accepted.

**The shape, in one sentence:** `hearth-control` holds an outbound message
session with GitHub for each runner label, records what GitHub says in Postgres,
and for each job it has room for, boots one fresh Firecracker machine that runs
one single-use runner and is then destroyed.

**Sources.** Designs read for this plan, none of them run:
[`actions/scaleset`](https://github.com/actions/scaleset) (GitHub's Go client),
[`runner-up`](https://github.com/kunchenguid/runner-up) (Go) and Vibemon's
`driver/src/ci/` (Rust, see [the Vibemon decision](../decisions/vibemon.md)).
All three are MIT at the core. Copied code or fixtures keep their notices.

## How this differs from the owner's text

The 2026-11-03 plan says:

> GitHub workflow_job webhook (reuses slice 4 triggers) -> boot a microVM from a
> Nix runner image -> register a just-in-time single-use runner token -> run job
> -> destroy VM and zvol. ZFS snapshots as the dependency cache. Labels like
> runs-on: hearth, hearth-4vcpu. Billing-style usage per second in Postgres.
> Before this exists: register CNO as a plain self-hosted runner for Hearth's own
> KVM tests.

| Owner's text | This plan | Status |
|---|---|---|
| `workflow_job` webhook | Scale set message session | **Changes it: O-1** |
| Reuses slice 4 triggers | No dependency on slice 4 | Follows from O-1 |
| Nix runner image | Ubuntu image for general CI | **Changes it: O-2** |
| JIT single-use runner | Same | Kept |
| Destroy VM and zvol | Same | Kept |
| ZFS dependency cache | Same, in piece 6 | Kept |
| `hearth`, `hearth-4vcpu` labels | Same: one scale set per label | Kept |
| Per-second usage in Postgres | Same, in piece 5 | Kept |
| CNO as a plain runner | Still needed, see "Limits" | Unchanged |

## Decisions for the owner

Implementation waits on O-1. The others can wait until the piece that needs them.

| # | Question | Recommendation | Why, and what it costs |
|---|---|---|---|
| O-1 | Scale sets or webhooks? | Scale sets, decided by piece 0 | Outbound only, so a Hearth behind NAT works. Messages are redelivered until acknowledged, so a missed webhook is not a failure mode. **Cost:** a preview API with a Go-only client, which Hearth would track by hand. Webhooks have a documented API, plus Vibemon's Rust and Hearth's existing HMAC check to build on. |
| O-2 | Which guest image? | Ubuntu for general CI; NixOS only for repos that opt in | NixOS is not on GitHub's supported list, and `actions/setup-python` says it "may not work" on unlisted distributions. **Cost:** Hearth's Ubuntu image is a downloaded rootfs with no build path, so this needs one. |
| O-3 | Repository or organization scope for the GitHub App? | Organization, with a runner group | Repository scope needs Administration read/write. Organization scope needs only Self-hosted runners read/write. **Cost:** an organization-level App and a runner group to maintain. The spike can use one test repository. |
| O-4 | Per-class egress allowlist? | Yes, CI machines get their own | The runner needs `*.blob.core.windows.net`. On today's host-wide allowlist every agent machine on the host could reach any Azure storage account. **Cost:** this brings forward what guest-egress E-11 calls later work. |
| O-5 | Build this straight after slice 1? | Yes, if O-1 is scale sets | Slices 2 to 4 would no longer come first. The real dependency is slice 1: guests have no other route out. |

## Decisions in this plan

| # | Decision | Why |
|---|---|---|
| R-1 | **Built into `hearth-control`, in Rust, with no sidecar.** The protocol client is its own small crate, `crates/hearth-actions` | One binary and one credential path. Committing a message before acknowledging it needs Postgres in the same process. A small crate builds without the whole control plane |
| R-2 | **Not a port of runner-up.** Windows, tart, Docker, the SSH agent, the setup file, the updater, borrow and drain are all dropped | Hearth has hosts, placement, Postgres and leases already |
| R-3 | **Commit, then acknowledge.** Each message is stored before `DeleteMessage`, and handling is idempotent | GitHub redelivers unacknowledged messages, so a crash repeats work and loses none |
| R-4 | **Scale from `statistics`, not from counting messages** | Responses hold at most 50 messages. GitHub's client docs say `TotalAssignedJobs` is the true figure. Job messages are kept for audit and usage |
| R-5 | **Reserve capacity before acquiring.** Placement must succeed first, and `AcquireJobs` only follows it | `placement.rs` already refuses over-capacity in the transaction. A job Hearth has no room for waits at GitHub and holds nothing |
| R-6 | **A runner is not bound to a job until `JobStarted`** | GitHub picks which job a runner takes, so the tables model runners and jobs separately |
| R-7 | **The job gate is the authority, and fails closed**, with an allowlist of events | Scale set messages do not say whether a pull request came from a fork, so only the guest can decide. See "The job gate" |
| R-8 | **The registration only travels over stdin on the vsock SSH path.** Never in boot args, the image, a zvol, a log or the journal | It is a credential until consumed. Vibemon uses an env var and runner-up's KVM provider uses SSH stdin; Hearth already has the SSH path |
| R-9 | **A started job outlives a control plane restart.** The guest runner detaches, and the machine powers off when the runner exits | A restart must not cost a running job. Power-off gives a completion signal independent of GitHub |
| R-10 | **Private repositories, same-repository jobs only** in this plan | GitHub says self-hosted runners "should almost never be used for public repositories" |
| R-11 | **CI machines get no Hearth credentials.** No gateway grant, git helper token or model settings | Gateway grants are scoped to a session, and a CI machine has no thread. This gets a test, not an assumption |
| R-12 | **The feature is off unless configured**, like `github_issue_trigger` | Omitted config means no session and no new behaviour, which is also the rollback |

**An exception to D9 to state plainly.** D9 says machines hold no long-lived
credentials. A CI machine holds the job's `GITHUB_TOKEN` and whatever secrets the
workflow passes it. Those are scoped to the job and destroyed with the machine,
but they are in the guest, and job code can read them.

## Protocol surface for the Rust client

Read from `actions/scaleset` at its current default branch; pin a commit in
piece 0. Its library code is about 3,500 lines, and its tests are more than twice
that by size.

- **Token chain:** App JWT (RS256), then `/app/installations/{id}/access_tokens`,
  then `/actions/runner-registration`, which gives the Actions service URL and an
  admin token. Each is refreshed before expiry.
- **Scale sets:** get, create and update under `_apis/runtime/runnerscalesets`,
  plus runner group lookup. `RunnerSetting.DisableUpdate` is true.
- **Session:** create, refresh with `PATCH` when the queue token expires and retry
  once, and delete on shutdown. A 409 is a conflict with another session.
- **Polling:** `GetMessage` blocks for about 50 s and returns 202 when there is
  nothing. It sends `lastMessageId` and `X-ScaleSetMaxCapacity`, and each attempt
  is bounded at 2 minutes. `DeleteMessage` is the acknowledgement. `Body` is a JSON
  string holding `JobAvailable`, `JobAssigned`, `JobStarted` and `JobCompleted`.
- **Work:** `AcquireJobs`, `GenerateJitRunnerConfig`, `GetRunner`, `RemoveRunner`.
- **Retries:** transport errors, 5xx except 501, and 429 up to 4 times with
  backoff. 429 honours `Retry-After`. A rate-limited 403 is not retried, except
  that the admin token exchange retries 401 and 403.
- **Types:** newtypes for scale set, message, request and runner ids.
  `JitConfig` and every token have no `Debug` output and no `Serialize`.

## Lifecycle

```text
GetMessage -> commit message and statistics -> DeleteMessage
                     |
      wanted runners = min(TotalAssignedJobs, max_runners) - live runners
                     |
  reserve machine (placement) -> AcquireJobs for JobAvailable
                     |
  GenerateJitRunnerConfig -> boot -> JIT over stdin -> runner online
                     |
  JobStarted binds the runner to a job -> job runs -> runner exits, guest powers off
                     |
  JobCompleted or stopped machine -> usage row -> delete machine and zvol
```

**Runner states:** `reserved`, `booting`, `registered`, `busy`, `finished`,
`failed`, `deleted`. **Job states:** `available`, `acquired`, `assigned`,
`started`, `completed`, `cancelled`. Each is a closed enum with its transitions
written once.

The cases that need their own tests, most of them learned from runner-up:

1. **Assignment taken back.** GitHub repeats `JobAssigned` then
   `JobCompleted(canceled)` up to 3 times when no runner takes a job. It is the
   same job. runner-up's README puts the window at five minutes, so
   acquire-to-online must fit well inside it. Piece 2 measures this.
2. **Cancelled before a runner took it.** The idle runner is removed with
   `RemoveRunner` before its machine stops. A runner GitHub says is busy keeps its
   job.
3. **Silent cancellation.** A job can go quiet with no message. runner-up rereads
   the workflow run after 10 quiet minutes, within a budget of 60 reads an hour.
4. **Boot failure after acquiring.** Destroy the machine and let GitHub take the
   job back. Do not retry the same registration.
5. **Control plane restart.** Sessions reopen, runners are reconciled against
   machines and GitHub, and a busy runner is left alone.
6. **Two control planes.** One session per scale set, held under a Postgres lease.
   The loser waits on 409. How long an orphaned session blocks after a crash is an
   open question.
7. **Job that never ends.** `max_job_minutes` stops it with an audit event. This is
   the one case where Hearth ends a running job.
8. **Idle sweep.** A CI machine holds a `machine_activity_leases` row so
   `idle_sweep` cannot stop it mid-job.

## The job gate

A small static Rust binary in the runner image, run through
`ACTIONS_RUNNER_HOOK_JOB_STARTED`. The runner's job-hooks ADR says the hook runs
before any step and any non-zero exit fails the job. That ADR is a design
document, not user documentation, so piece 2 proves the behaviour against a real
runner. It also says there is no timeout, so the gate must not block.

It allows a job only if all of these hold, combining runner-up's fork guard with
Vibemon's repository check:

- `GITHUB_EVENT_PATH` is readable and holds exactly one JSON object.
- `repository.id` equals the id delivered with the registration, and
  `repository.private` is true.
- `GITHUB_EVENT_NAME` is on the allowlist: `push`, `pull_request`, `merge_group`,
  `workflow_dispatch`, `schedule`, `release`.
- A `pull_request` has head and base repository ids that are equal and positive.
  A deleted fork has no id and is refused.

Comment and review events and `workflow_run` are refused by default. runner-up
allows comment events, and Hearth does not because such a workflow can check out
pull request code. A refused job fails at "Set up runner" and the machine powers
off. Fuzz the event parser with a new `fuzz/` target. runner-up's event fixtures
are the starting corpus.

## Egress

Slice 1 is a hard dependency: guests have no other route out, and PRs #6 to #12
are unmerged with acceptance not yet run.

- **Names, from GitHub's communication requirements:** `github.com`,
  `api.github.com`, `*.actions.githubusercontent.com`, `codeload.github.com` and
  `*.blob.core.windows.net`. Without the last, logs and artifacts do not upload.
- **Allowlist.** Hearth's list is per host today (`SharedAllowlist`, E-11), and
  each machine has its own listener. A CI class can hang off that listener (O-4).
- **Limits.** E-10 caps a machine at 200 MiB/min and 64 tunnels, and CI downloads
  will hit that. Add a per-class limit, and measure before picking a number.
- **Compatible by design.** The runner's docs warn that TLS inspection breaks it.
  Hearth passes TLS through untouched.
- **Proxy variables.** The runner reads lowercase `https_proxy` at startup, and it
  must be set explicitly. Whether steps inherit it is not established by GitHub's
  docs, so piece 3 tests it. A tool that ignores the proxy fails closed.
- **`no_proxy`.** The runner takes hostnames only, not IPs or CIDRs. Hearth's E-12
  value of `localhost,127.0.0.1` needs checking against that.

## Configuration

```toml
[github_actions]
client_id = "..."
installation_id = 123
private_key_file = "/etc/hearth/github-actions-app.pem"   # 0600, like secret_file

[[github_actions.scale_set]]
target = "https://github.com/PermutationResearch/hearth-ci-test"
label = "hearth"
team = "ci"
runs_as = "<person uuid>"
image = "ubuntu-ci"
vcpus = 2
mem_mib = 4096
disk_gib = 20
max_runners = 2
max_job_minutes = 360
```

## Pieces

**Piece 0: the client and one real job, with no VM.** Needs no sudo, KVM or egress.

- `crates/hearth-actions`, with the surface above and few dependencies.
- Record the real Go client's traffic against a private test repository, scrub
  every token, and replay it against the Rust client as fixtures.
- A small example binary: open a session, take one job, and hand it to a plain
  runner process in a scratch directory.
- **Done when:** a real `runs-on: hearth-spike` job goes green through the Rust
  client, and a token expiry, a redelivered message and a take-back each pass.
- **O-1 is decided here.** Switch to webhooks, using Vibemon's design, if the
  client's library code outgrows the Go version's 3,500 lines, or if the token
  chain or session handling cannot be made reliable.

**Piece 1: the state machine, on recorded messages.** Tables, then the two enums
and the commit-then-acknowledge loop in `hearth-control`, driven by replayed
messages and a fake host. Use deterministic simulation with controlled time and
injected failures for the cases above, and a property test that any redelivery
order reaches the same state. **Done when** the eight cases pass and each new
test has a red proof.

**Piece 2: one job in a real machine.** The image with a pinned runner and its
checksum, the gate, registration over stdin, the guest unit and power-off.
Stacked on slice 1. **Done when** on a Linux KVM host, a real job runs green in a
Firecracker machine, a fork pull request is refused at "Set up runner", the
machine and zvol are gone afterwards, and no registration appears in the disk,
journal or logs. Record acquire-to-online time. The owner runs anything that
needs sudo.

**Piece 3: egress for CI.** The class allowlist and limits (O-4), the proxy
variables reaching the runner and its steps, and `actions/checkout`,
`actions/cache` and `upload-artifact` working through the proxy. **Done when** a
job using all three passes and a non-CI machine on the same host still cannot
reach `*.blob.core.windows.net`.

**Piece 4: isolation.** Prove R-11 from inside a job: it cannot get a gateway
grant, a git token, another machine's address or the host's services. **Done
when** each attempt is refused and recorded by a test that runs as a job.

**Piece 5: operating it.** Multiple labels and sizes, the restart and two-control-plane
cases on a real host, per-second usage rows, audit events and a console view of
runners and jobs. **Done when** a job survives a control plane restart and the
usage row matches the machine's lifetime.

**Piece 6: dependency cache.** A later decision, not part of the first release.
ZFS snapshots per (repository, label). Only a `push` to the default branch may
write a snapshot, and pull request jobs may only read one; otherwise a pull
request can poison later builds. Warm templates from the Vibemon decision belong
here too.

## Gates and proofs

Following the egress work: `scripts/gate-actions.sh`, red proofs in
`tests/mutations/actions-*`, and a decision log at
`docs/decisions/github-actions-runner.md`. Proofs only cover the defects they were
written for: 33 of 33 egress proofs passed with ten real bugs present. So each
piece also gets a review before it is called finished. Choose migration numbers
only after reconciling `schema_migrations`, because 0089 to 0091 are already
claimed by the egress branches.

## Limits

- **Hearth's own KVM tests.** These need `/dev/kvm` and root, which a Firecracker
  guest is unlikely to offer. The owner's CNO plain-runner step stays necessary
  after this ships. It is also not fresh per job, so it should serve trusted
  branches only.
- **Container jobs.** `container:` jobs and Docker actions need Docker in the guest,
  and are unsupported here. Say so in the docs and let such jobs fail visibly.
- **Architecture.** Everything proven so far is aarch64, while the deployment
  target is x86_64 and x86_64 Hearth has never booted. GitHub's supported list
  shows only x64, though runner-up reports arm64 Linux machines work. Build the
  image per architecture from the start, and repeat piece 2 on x86_64 before
  calling it finished.

## Open questions, answered by the pieces

1. How long does an unused JIT config stay valid? GitHub's docs do not say. (0)
2. How long does an orphaned session block a new one after a crash? (0)
3. Which guest account takes the registration? Not root with the operator key,
   which forces a power-off. (2)
4. How long is acquire-to-online on a real host? (2)
5. Do steps inherit the runner's proxy variables? (3)
6. Has the CNO plain runner been set up? Nothing read for this plan says so.

## What the owner provides

- For piece 0: a private test repository and a GitHub App installed on it, with
  Administration read/write and Metadata read-only. Hearth should not paste a
  token anywhere: the App key goes in a local file.
- From piece 2: a Linux KVM host with systemd 257+ and ZFS. `hearthtest` has
  systemd 259, and its disk needs unlocking. Anything using sudo is run by the owner.

## Not in this plan

Public repositories, fork pull requests, Windows and macOS guests, organization
autoscaling across hosts beyond what `placement.rs` already does, runner
self-update, billing beyond the usage rows, and D9's forge broker.
