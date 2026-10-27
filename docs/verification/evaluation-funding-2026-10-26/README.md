# Evaluation funding component verification

Source base: `5bb444c6e33c97c0ba81a5954e8c1597a42b1233`.
Branch: `codex/eval-hard-budget-01a17afb`.
Scope: the opt-in evaluation runtime and migration 63, reviewed with working-tree changes included. No primary-checkout integration, deployment, paid model call, published skill or live pilot target occurred.

## Environment

The owner explicitly allowed isolated macOS component tests after fcnest failed to become SSH-ready. Native arm64 Rust 1.99.0, private Cargo metadata/target directories, offline locked dependencies and one build job were used. PostgreSQL 16 ran under a private directory and Unix socket on port 55497, with TCP disabled. Tests created disposable databases, fake host identities and a local scripted HTTP provider. No provider credential was configured. This evidence qualifies component behavior on macOS; it does not qualify a Linux guest or arbitrary paid endpoint.

## Passing checks

- 74 control-plane component tests: evaluation funding (24), eval cases (5), configuration (1), gate (9), graders (12), runs (10), migrations (9), heartbox migration (2), session migration (2).
- 22 provider transport unit tests, including four output-limit/legacy-omission cases.
- Fresh migration and schema-62 upgrade, migration idempotence, preserved existing identity/checksum, restricted application-role admission and settlement.
- Provider crate strict Clippy, all targets: passed.
- Scoped rustfmt and `git diff --check`: passed.

Control command (with the private Cargo/DB environment):

```sh
cargo test --locked --offline -j1 -p hearth-control \
  --test evaluation_funding --test eval_runs --test eval_cases \
  --test eval_graders --test eval_gate --test eval_configuration \
  --test migrations --test heartbox_migration --test heartbox_sessions_migration \
  -- --test-threads=1
cargo test --locked --offline -j1 -p hearth-agent-provider-http --lib -- --test-threads=1
```

The funding suite checks missing/expired/revoked grants, immutable binding and identity, explicit thread/run limits, shared pilot allowance, complete-call reservation, compression, follow-ups/retries, concurrent admission, uncertain/malformed/over-bound usage, cancellation, durable reopen and authorization. Budget admission is checked by observed upstream request counts, including the first turn.

## Failures and limits

Initial fixture failures were corrected: public authorized thread lookup replaced a private test API, scripted cycle keys use the provider's required `session:turn` shape, and uncertain replies are asserted through the public event journal. All corrected cases passed in the 74-test run.

Strict control-plane Clippy failed on existing fleet warnings (collapsible conditionals, nested formatting and question-mark advice). Those four fleet files are byte-identical to the base. The final non-strict diagnostic pass completed with exactly eight existing warnings: seven in those fleet files and one pre-existing conditional in `main.rs` (now line 945). It reported no warning in the added funding code or test. An earlier owned test-helper clone warning was corrected. Strict Clippy is not claimed as passed for the control-plane crate.

The declared full-call capacity remains an operator/provider contract. The protected runtime refuses missing capacity and sends an explicit output maximum, but does not make a remote provider obey a falsely declared capacity. A paid endpoint requires separate bound qualification before any pilot call.

## Regression proofs

The repository runner caught all three committed defects, with a passing one-test baseline before each mutation and source restored afterward:

```text
CAUGHT    evaluation-grant-required
CAUGHT    evaluation-thread-full-reservation
CAUGHT    evaluation-pilot-full-reservation
regression-mutation-check: all 3 defects caught
```

The missing-grant mutant sent one unauthorized upstream request instead of zero. The thread-limit mutant sent two requests instead of one when only 30,000 tokens remained for a 32,000-token call bound. The pilot-limit mutant allowed another independent thread to spend past its shared remaining reservation allowance. Replay with the private test environment and the explicitly authorized macOS exception:

```sh
HEARTH_ALLOW_MAC_COMPONENT_TESTS=1 bash scripts/regression-mutation-check.sh \
  evaluation-grant-required evaluation-thread-full-reservation \
  evaluation-pilot-full-reservation
```

The final restored-source funding run passed all 24 tests (zero failures or filtered tests, 80.10 seconds), after the mutations were removed. The private PostgreSQL cluster was then stopped successfully; its data directory was retained.

These proofs concern the three named admission guards. They do not establish arbitrary upstream-provider bound enforcement.

## Disposable fcnest pilot

The existing capacity gate requires at least 16 GiB; the external backing volume had approximately 2 GiB free. The attempted fcnest start did not become SSH-ready (forwarded SSH refused, guest address unreachable), and Lima exited with `did not receive an event with the running status`. A graceful stop completed and returned the VM to its stopped state. No forced stop, disk repair, capacity-guard reduction or unrelated deletion occurred.

The next runnable pilot step is to restore fcnest boot/network readiness and satisfy the existing capacity guard, then provision a new empty team and one fresh machine, pin a qualified evaluation route, issue its sole grant (at most 500,000 pilot / 50,000 per thread), and run the prepared baseline there. Production/shared targets must not be reused.

An hourly follow-up was created after the owner explicitly authorized it in this chat: `resume-disposable-hearth-evaluation-pilot`. It checks readiness and capacity, stays quiet for unchanged blockers, and only continues on the disposable target after the documented gates pass.
