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
`cargo test -p hearth-control --test it_platform service::`. From `web/console`, `npm test`,
`npm run typecheck`, and `npm run build` are the console checks. `cargo fmt --all -- --check`
is the formatting check.

Firecracker, ZFS, and Dex are not installed. Smoke scripts and `scripts/dev-stack.sh`
need a host that has them.

## Enforcement

A note can be ignored; a failing check cannot. When you fix a bug, add the
strongest check that would have caught it:

1. **A type**, when the bad state can be made unrepresentable within Rust.
2. **A repo check**, when the mistake is visible in source: a clippy
   `disallowed-methods` entry, or a `scripts/*_guard.py` for anything clippy
   cannot see (Nix, shell, SQL, or more than one crate).
3. **A test with a red proof**, for behaviour. Most bugs end here, and that is
   a correct outcome. Do not write a rule that would not have caught the bug.

- **Prove every rule.** Replay the original defect through `tests/mutations` and
  watch the rule go red. A rule that has never failed is not coverage.
- **Keep commit-time guards fast.** Check-only, no compilation, no fixers. Record
  existing debt in a baseline file, as `scripts/ledger-column-guard.baseline`
  does, so the guard fails on new debt only.
- **Scope compiler rules by crate or module.** List methods in `clippy.toml` and
  deny them where they apply, as `crates/hearth-control/src/lib.rs` does. Prefer
  a crate boundary or `pub(in path)` when the rule is about who may call what.
- **A rule nothing runs is not enforced.** Name the hook or gate that runs it, and
  say so plainly if there is none. Commit hooks live in `.git/hooks`, so a new
  clone has none until they are installed; `scripts/check-git-hooks.sh` shows
  whether this checkout has them. Clippy and `scripts/gate-*.sh` do not run from
  the hooks, so run the gate for the area you changed.

### Formal models

- One TLA+ spec per stateful protocol in `docs/formal/`, with its own
  `scripts/gate-<area>.sh` and red proofs. Stateless logic such as a matcher gets
  property tests and fuzzing instead.
- A TLC pass is about the model. Each action's mapping to Rust is checked by hand
  until a drift check exists, and that check belongs in the gate, not in a skill.
- TLC at a version pinned by hash is the only result that counts. Any other
  checker is advisory. If they disagree, TLC stands until the disagreement is
  explained.

## Lessons

Durable lessons with their evidence. Add one only after a real mistake.

- **A limit is enforced only where the request path takes it.** The egress
  draft created its per-machine tunnel semaphore and unit-tested it, but no
  request ever acquired it, so the 64-tunnel limit did nothing
  (`docs/decisions/guest-egress.md`, 2026-11-03). Test a limit through the
  seam a request goes through, and give it a red proof that removes the
  acquire (`tests/mutations/egress-tunnel-limit`).
- **Slice gates live in `scripts/gate-<area>.sh`, decisions in
  `docs/decisions/<area>.md`.** A gate prints PASS or FAIL per step and
  replays its area's red proofs. A decision log is append-only and dated.
  Start with `scripts/gate-egress.sh` and `docs/decisions/guest-egress.md`.
