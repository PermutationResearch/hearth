# Hearth agent instructions

## Rust review guidance

For Hearth Rust implementation and review, load the Codex `rust-best-practices`
skill adapted from [BeautifulRust](https://github.com/morganlinton/BeautifulRust),
including its `references/codex-hearth-review.md`. The owner's Codex installation
is at `/Users/cno/.codex/skills/rust-best-practices/SKILL.md`; if unavailable,
report that and use the same ownership, error propagation, async lifecycle,
resource cleanup and API-contract criteria directly.

Review the requested Rust scope before declaring implementation complete. For
review-only requests, report findings without changing production code. Record
the reviewed commit and whether working-tree changes were included. Separate
behavioral findings from optional style advice and state exactly which checks
ran. Existing project contracts, closer instructions, check scripts and build
environment take precedence over the skill's generic commands.

Preserve unrelated shared-checkout edits. Do not run deployment, installation or
shared-VM sync commands merely to perform a code review.

## Types and test feedback

Apply these rules when designing, implementing, reviewing or testing behavior.

- Make illegal states unrepresentable: use enums for mutually exclusive states,
  newtypes for distinct IDs and units, and private fields with validated
  constructors for constrained values. Carry validated types through internal
  APIs so callers inherit the invariant. Validate untrusted input at boundaries;
  use runtime or database checks for rules that depend on external state.
- For each changed invariant, identify what the compiler enforces and what needs
  runtime evidence. Run the owning typecheck and focused tests early, then use
  their diagnostics to guide the next edit. Keep feedback local and actionable.
- Use property tests for broad input spaces and state transitions. State an
  independent invariant or reference model; include boundary cases, shrink
  failures, and retain a reproducible seed or minimized case. Extend the existing
  `proptest` suites where they own the behavior.
- Fuzz parsers and protocol boundaries with the existing `fuzz/` targets, extending
  them for changed input contracts. Assert useful properties such as round trips
  or chunking invariance where applicable, alongside panic freedom. Retain
  minimized failures as regressions; report the target and run duration.
- For interacting lifecycle, scheduling or recovery behavior, prefer deterministic
  simulation with controlled time, randomness, scheduling and injected failures.
  Retain the seed and event trace needed to replay a failure, and join spawned
  work before asserting completion. Describe the simulated boundary precisely:
  scripted providers and component fakes alone do not establish full-system
  deterministic simulation. Introduce broader infrastructure only for a concrete
  behavior that needs it, within the requested scope.
- Prefer expect tests for structured observable output: render a small, stable
  text representation and compare it with a checked-in inline expectation or
  fixture. A failing test must show the expected/actual diff. Normalize incidental
  timestamps, paths and IDs while preserving meaningful ordering and values.
  Review every expectation change as a behavior change; keep unrelated behavior
  in separate expectations. Printing output without comparing it is diagnostic
  logging, not an expect test. Choose assertions instead when they explain the
  invariant more clearly, and reuse existing test tools before adding a library.
- Test through public seams. Prove regression tests fail without the fix in an
  isolated copy. Report exact commands, nonzero selected test counts, failures
  and skipped checks. A historical pass does not verify the current change.

## Source integration

Read `docs/operations/source-integration.md` when combining work from multiple
chats, cleaning worktrees, or selecting source for a build/deployment. Keep
unfinished experiments separate from the integrated primary checkout; verify
and commit completed source rather than leaving it solely in a shared old tree.

## Cloud Agent

The Cloud Agent image has Rust 1.99.1, Node 24.22.2, and PostgreSQL 16.
Postgres is started on boot. Login shells export this from
`/etc/profile.d/hearth-dev.sh`:

```bash
export HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres'
```

The `ubuntu` role can create databases. Tool tests that start a guest sshd
need `/usr/sbin/sshd`.

Host tests use `FakeSys` and need no root, KVM, or ZFS: `cargo test -p hearth-host`.
Control-plane tests need the database URL above, for example
`cargo test -p hearth-control --test service`. From `web/console`, `npm test`,
`npm run typecheck`, and `npm run build` are the console checks. `cargo fmt --all -- --check`
is the formatting check.

Firecracker, ZFS, and Dex are not installed. Smoke scripts and `scripts/dev-stack.sh`
need a host that has them.
