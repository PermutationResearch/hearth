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

## Evidence

| Check | State |
| --- | --- |
| `hearth-actions`, `hearth-ci-gate` tests, 18 red proofs at `9ee5c1d2` | Passed natively |
| Rust client's requests match the Go client's (21 exchanges, stand-in) | Passed |
| A real job through GitHub | Not run: needs the owner's App |
| Driver and its tests | Not compiled yet |
| `hearth-control` adapter, migration 0092 | Not compiled yet |
| Egress classes in `hearth-egress`, `hearth-host` | Not compiled yet |
| CI image | `nix eval` checks pass, derivation resolves; not built or booted |
| A job in a real machine | Not run: needs root on Linux KVM |
