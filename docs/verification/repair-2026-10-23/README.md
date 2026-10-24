# Repair verification — 2026-10-23

**Prototype — repair with scoped build/test evidence. Production-verified: no.**

This record transcribes results supplied by the owner from the separate **"OMP fix" Claude session** on build VM **`fcnest` (nested Lima)**. This session did not rerun these commands, independently recompute the supplied tree hashes or inspect the external logs. These are reported Linux/PostgreSQL test results, not production, physical-host, real-appliance or current whole-workspace qualification.

**Task disposition:** "Establish a safe Linux/PostgreSQL/SSH verification environment and run focused Rust checks" is complete on the owner-supplied fcnest results recorded here, not execution by this session. The two initially broken mutation proofs were subsequently remade and caught as recorded in the addendum below; uncovered targets, other replays and physical qualification stay open. Do not add results from different source states or feature sets into a product-completion total.

## Source identity

Base commit: `3f04453f198ec7d1e61e1632a7993a7a3325a757`. The tested source includes the uncommitted repair and OMP fix's corrections; nothing was committed. Binaries report `3f04453f198e-dirty`.

The owner's tree identity is SHA-256 over `git diff HEAD` plus the SHA-256 of every untracked file, excluding `docs/.verify-deps-*`. This records the supplied identity scheme, not a new independently reproduced hash or an assertion that later documentation edits have the same identity.

| Source state | UTC timestamp on 2026-10-23 | Reported tree SHA-256 |
|---|---|---|
| Before OMP fix's corrections | 06:54:53Z | `c3dd9a7093e0028b9fe13db4a3cce19c4bb5a932c4996717cf28262d3b17d0b3` |
| Fixed tree, full suites | 18:19:36Z | `de2c66c4de1325f810694a92d5b837c801c8bc02b49a8370674b0026b5727966` |
| After an `audit_atomicity.rs`-only change | 18:49:28Z | `f3e74cc5771d4c6fda1d5ed850636d4b35ab1c4ac86c50d583d720cfe671a589` |
| Earlier tree plus the two remade mutation proofs | 19:03:55Z | `425f9848d9738042c4664e550a13e742defd9b645a654ab1d2ffad97135e97fd` |

### Corrections reported by OMP fix

The owner reports these changes are present in the shared working tree via `claude-fixes.patch`:

- `crates/hearth-control/src/threads/run.rs`: check reconciliation before `turn.started`; a permanent compressor rejection falls back to a cut, while `Ambiguous` still fails the turn.
- `thread_tools.rs`: supply `kind` for `lsp_find`.
- `people_accounts.rs`: receipts carry power state `running`; add a missing-policy case.
- `audit_atomicity.rs`: accept both safe wake interleavings.
- `gateway_accounting/evidence.rs`: a live owner's work is not recovered; its idle deadline ends it.

## Commands and environment

Commands ran **inside `fcnest`**, with the environment set as in `scripts/lima-dev.sh`. The session used a copy of its sync operation excluding `docs/.verify-deps-*`. This record does not authorize invoking the sync script against any live instance.

Full control suite:

```sh
cargo test --release --locked --offline -j1 \
  --config profile.release.package.hearth-control.opt-level=0 \
  --no-fail-fast -p hearth-control
```

Synthetic-provider targets, with the same build flags:

```sh
cargo test --release --locked --offline -j1 \
  --config profile.release.package.hearth-control.opt-level=0 \
  --no-fail-fast -p hearth-control --features synthetic-provider \
  --test gateway_grants --test gateway_accounting --test gateway_proxy \
  --test native_gateway --test native_runtime --test native_guest_acceptance \
  --test provider_native_permissions --test provider_native_lifecycle \
  --test provider_sessions --test console_telemetry
```

The profile uses `--release` but explicitly sets `hearth-control` optimization level to zero. It is not evidence of a fully optimized release build. The owner did not supply the exact repeat-run command lines for `audit_atomicity`, or separate host/CLI command lines; their reported outcomes are retained without inventing commands.

## Reported suite outcomes

| Source state / suite | Targets | Passed | Failed | Ignored |
|---|---:|---:|---:|---:|
| Fixed full-suite tree: `hearth-control` | 106 | 633 | 0 | 15 |
| Fixed full-suite tree: synthetic-provider selection | 10 | 102 | 0 | 1 |
| Before fixes: `hearth-control` | Not supplied | 627 | 6 | 15 |
| Before fixes: synthetic-provider selection | Not supplied | 101 | 1 | 1 |
| Before fixes: `hearth-host` | 20 | 157 | 0 | Not supplied |
| Before fixes: `hearth-cli` | 7 | 45 | 0 | Not supplied |

All seven pre-fix failures reproduced in three of three runs. After the final `audit_atomicity.rs`-only change, that target passed **4/4 in each of three runs**. Its `guarded_wakes_and_rpc_failures_finish_with_a_bounded_pool` test passed **1/1 in each of five isolated runs**. These repeats are stability evidence for the named tests, not additional unique tests or a full-suite rerun at the final hash.

## Mutation evidence

Reported protocol: the check passes on the intact source, fails with `defect.patch` applied, matches `expect`, then the patch is reverted. Compile failures and killed builds are not catches.

Two harness deviations from `scripts/regression-mutation-check.sh` were reported: use plain `cargo` inside the build VM rather than `bash scripts/lima-dev.sh cargo`, and give plain `cargo test` the release/profile flags above. `thread-budget-stops` additionally required `-j 1` instead of its committed check's `-j 2`.

The initial report identifies fixed-tree versus initial-tree proofs, but does not assign an individual timestamp/hash to each proof. The later addendum supplies a shared timestamp/hash for its two remade proofs. Do not infer per-proof continuity beyond that supplied scope.

### Fixed-tree reported catches

- `unprivileged-roster-receipt-required`
- `activity-lease-holds-the-machine`
- `activity-lease-lapses`
- `machine-route-outsider-denial-reads-the-same`
- `reach-stays-within-its-query-budget`
- `run-looks-up-its-open-run-once`
- `tasks-person-add-needs-editor`
- `tasks-team-list-follows-machine-roles`
- `thread-budget-stops`: caught with `-j 1`; its committed `-j 2` check OOM-killed `rustc` in `fcnest`. The killed run is not a catch and the committed configuration is not qualified by the serial result.

### Initially broken fixed-tree proofs — historical, superseded by addendum

- `agent-certs-force-no-new-privs`: stale test name after the repair.
- `my-roles-report-only-grants`: its defect no longer compiles.

At the initial report, neither was a catch: the certificate proof named a stale test and the roles defect did not compile. The later addendum below records their successful remakes and green/red outcomes. Preserve the initial failures; compile failure itself was not privilege or authorization evidence.

### Initial-tree reported results

At the 06:54 source state, these nine proofs caught their defects:

- `human-logins-deny-privilege-gains`
- `legacy-guest-sudo-is-scrubbed`
- `operator-key-is-fixed-poweroff-only`
- `legacy-written-rosters-require-owner-cutover`
- `activity-lease-holds-the-machine`
- `activity-lease-lapses`
- `agent-calls-cannot-gain-privileges`
- `reach-stays-within-its-query-budget`
- `tasks-updates-run-unasked-in-ask`

`unprivileged-roster-receipt-required` **survived** on that initial tree; its fixed-tree catch is recorded separately above. Preserve the survivor rather than presenting only the later green/red result.

The checks for `legacy-guest-sudo-is-scrubbed` and `operator-key-is-fixed-poweroff-only` were subsequently edited by this session. Their initial Linux results cover the older scripts, not the current wrappers. The current wrappers have separate native macOS green/red evidence in the [architecture repair status](../../ARCHITECTURE.md#working-tree-repair-status); that is file-policy evidence, not Linux kernel qualification.

### Initial ad hoc observations — no retained runnable proof at that report

These four proofs were not committed and are not coverage of retained mutation checks:

- `lsp-start-waits-for-approval`: caught.
- `live-gateway-owner-not-recovered`: caught.
- `uncertain-wake-start-not-resent`: caught once, but depends on wake timing; no stable red proof established.
- `lsp-start-is-not-replayed`: survived as expected because `replay_on_restart` makes any changing tool `Never`. This mutation does not independently prove the replay guarantee.

The report supplies these outcomes, not a rerun of these four proofs on the final source state.

## Limits and remaining work

For the committed candidate, the first four limits below are closed by the [final candidate verification](#final-candidate-verification--omp-fix-2026-10-24); the others stand.

- No post-fix `hearth-host` or `hearth-cli` suite was run. Later CLI changes removed `tests/machine_accounts.rs` and edited `src/main.rs` and `tests/providers.rs`; the earlier Linux 45/45 does not cover the current CLI. Separate scoped macOS CLI results do not replace that Linux run.
- The full suites belong to the 18:19 tree. Named audit checks were reported after the 18:49 audit-only change, and only the two remade mutation proofs were reported at the 19:03 tree; no full-suite rerun at that hash was supplied.
- Other committed mutation replays were not run on the fixed tree. Earlier blanket patch-applicability checks are not evidence that those proofs still execute or catch their defects. The two initially stale proofs have the later, narrowly scoped catches below.
- At the initial report, the four ad hoc observations had no retained runnable red proofs. Later source inspection found retained approval/replay/live-owner/wake checks, as recorded in the readiness continuation below; new execution results are still required, especially for the lock-synchronized wake case.
- Ignored tests remain ignored; test target names such as `native_guest_acceptance` do not establish a live guest, paid provider call or production integration.
- No physical host was exercised. Nested Lima does not qualify physical NixOS/KVM/ZFS, fixed-appliance/jailer/vsock composition or known-hash file survival across stop/start/reboot/crash.
- `hearth` at localhost port 55278 is the live instance, not a build VM. Do not use it, its host-agent socket or `/Volumes/HearthVM/staging` for this session's verification or request sandbox access to them.

External detail locations supplied by the owner, **not accessed by this session**:

- `/Volumes/HearthVM/staging/hearth-fix-20261023T085141/README.md`
- `/Volumes/HearthVM/staging/hearth-rust-verify-20261023T025453/README.md`

The supplied message is the provenance for this transcription. No external-folder access is needed to retain these results, and no new execution or access grant is implied.

## Addendum — two remade mutation proofs, 2026-10-23T19:03:55Z

**Prototype — owner-reported nested-Lima mutation evidence, not production qualification.** The owner supplied this addendum from OMP fix; this session did not rerun the proofs or access the logs.

Both proofs were remade in `~/hearth/tests/mutations` and proven in `fcnest` on the earlier tree plus those files, with supplied tree SHA-256 `425f9848d9738042c4664e550a13e742defd9b645a654ab1d2ffad97135e97fd` at `2026-10-23T19:03:55Z`.

- **`agent-certs-force-no-new-privs` — CAUGHT.** The check now names `agent_certificates_force_the_agent_launcher_and_human_certificates_allow_interactive_dispatch`. Its `defect.patch` was regenerated against repaired `service.rs`, retaining the same defect: agent certificates receive no force-command. The intact copy passed one test; the mutant failed at `ssh_certs.rs:146` with `"Critical Options: (none)"`.
- **`my-roles-report-only-grants` — CAUGHT.** Its regenerated `defect.patch` retains the same defect: admins receive an implied `Owner` in `my_roles`. It now uses `registry::team_role(&*client, …)`. The intact copy passed one test; the mutant failed at `service.rs:247` with `"an admin holds no role by default: {…: Owner}"`.

OMP fix used its VM runner because `scripts/regression-mutation-check.sh` refuses to run while `service.rs` is dirty. This is evidence of the remade proofs through that runner, not a claim that the standard dirty-tree runner was changed or executed successfully. No exact addendum command lines were supplied.

Reported log directory, not accessed by this session: `/Volumes/HearthVM/staging/hearth-fix-20261023T085141/mutants/mutants-20261023T190359Z/`.

These results close the two stale-proof gaps from the initial report. They do not extend the earlier full-suite results to this later hash, cover post-fix host/current Linux CLI targets, qualify other unrun replays, stabilize the timing-sensitive uncertain-wake proof or establish physical-host verification.

## Readiness continuation — selected repair/readiness scope

The owner selected **repair and readiness gates first**, not immediate implementation of the entire product/Cloud roadmap. Current-tree Linux verification remains assigned to the separate **OMP fix session**, which will supply results. This session must not connect to the live `hearth` VM, request its access, use its host-agent socket or use external staging.

**Implemented — scoped build-identity repair:** `service::usage::skew` now reports `unknown` if either label ends in `-dirty`. A commit plus that suffix identifies neither uncommitted source nor matching binary contents. The permanent `machine_usage::dirty_build_labels_do_not_establish_build_identity` regression covers equal dirty labels, dirty host only, dirty control only and different dirty labels. Clean-build same/different/unknown behavior remains covered by the existing test.

The actual production `skew` function and both permanent test bodies were copied without behavioral changes into a disposable, dependency-free Rust smoke. Before the fix: one passed, the dirty-label test failed with `abc-dirty vs abc-dirty`, `same` versus `unknown`. After the fix: both passed. Removing only the dirty-label guards: the dirty-label test failed again at that intended assertion. Commands used `rustc --edition=2024 --test` and the resulting test binary with `--test-threads=1`. This is actual-function macOS smoke evidence, not a complete `hearth-control` build or execution of the retained fcnest wrapper. The `dirty-builds-do-not-prove-equality` replay is retained for that Linux run.

**Implemented source, execution evidence pending — concurrent proof updates preserved:** the current `thread-budget-stops/check` already uses `-j 1`; no duplicate change was needed. Four later retained replays exist: `lsp-start-waits-for-approval`, `interrupted-call-replays-only-when-safe`, `gateway-recovery-spares-a-live-owner` and `uncertain-wake-start-not-resent`. The latter names `audit_atomicity::a_wake_authorized_before_a_quarantine_never_sends_its_start`, which holds the machine advisory lock, observes the waiting wake, quarantines, then releases it. This replaces a scheduler-order assumption with an observed synchronization boundary. Their current-wrapper passes/catches and repeated Linux stability results have not been supplied here; source presence does not close that evidence gate.

Next results to retain from OMP fix: current host/CLI suites, the changed machine-usage regression and its red proof, current retained recovery proofs with stability repetitions, final candidate/profile/feature scope and applicable optimized/lint checks. The prior supplied hashes remain historical source identities; these later edits do not inherit them. Physical-host, real-appliance/jailer/vsock and cross-store recovery qualification remain separate and unestablished.

### Checks exercised in this readiness continuation

- `PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=../scripts python3 -B -m unittest test_shared_smoke_resources test_smoke_resources test_filesystem_helper` from `docs/`: **61 passed**. Local command/parser fixtures only; no actual sudo, ZFS, SSH or VM work.
- Four local replays passed intact and failed at their `expect` assertions in separate disposable script copies: `shared-smoke-owner-preserved`, `shared-smoke-helper-intent-preserved`, `shared-smoke-key-snapshot-preserved`, `appliance-policy-inputs-required`. Each copied source was restored; the shared checkout was never mutated for these proofs.
- The build-identity actual-function smoke passed both permanent tests, and the dirty-label test failed before the fix and with the guards removed, as recorded above. The retained replay's patch applies; its full fcnest wrapper remains unexecuted here.
- `rustfmt --check --edition 2024 --config skip_children=true` passed for changed `service/usage.rs` and `tests/machine_usage.rs`.
- `shellcheck --severity=warning` passed for the new build-identity check and the existing approval/replay/live-owner/wake/budget checks inspected in this continuation.
- All **95 retained `defect.patch` files** passed `git apply --check` against the current source at this check. This is applicability, not 95 executed red proofs or final-candidate qualification.

Documentation reconciliation preserves dated failures while correcting current summaries: skills/eval integration already exists; automated skill review/import/export and outcome cases remain planned; `MACHINE_TOOLS` already includes LSP/debug; human/agent Linux catches and the later certificate catch have reported evidence. No product feature, provider enablement, deployment or physical qualification was added by these documentation corrections.

## Final candidate verification — OMP fix, 2026-10-24

**Prototype — nested-Lima component evidence, not production qualification.** Run by the "OMP fix" Claude session.

**Source.** Tree `0f0bec93102e55613ca360ff5e09275280a58196`: origin `slice-2/control-plane` at `622f8a8`, plus this repair, the dirty-build fix (`dirty-builds-do-not-prove-equality`), OMP fix's corrections and four new proofs. Left out: the native-prompt work begun after the remaining-work review (`threads/native_runtime/prompt.rs` and its related edits, and the three `native-*` proofs), the untracked `2026-10-19` `source.tar.gz` copies, and `docs/.*` scratch. The committed tree differs from it only in this section, the mutation README's status paragraph and the replay count in `ARCHITECTURE.md`.

**Environment.** Lima VM `fcnest` (Ubuntu 24.04 aarch64, PostgreSQL 16), with the tree extracted by `git archive`; `CARGO_TARGET_DIR=~/hearth-target`, `CARGO_INCREMENTAL=0`, `HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres'`; `cargo test --release --locked --offline -j1 --config profile.release.package.hearth-control.opt-level=0 --no-fail-fast -p <crate>`.

| Run | Targets | Passed | Failed | Ignored |
| --- | --- | --- | --- | --- |
| `hearth-host` | 20 | 157 | 0 | 0 |
| `hearth-cli` | 6 | 45 | 0 | 0 |
| `hearth-control` | 106 | 636 | 0 | 15 |
| `hearth-control --features synthetic-provider`, the 10 gated targets | 10 | 102 | 0 | 1 |
| console `npm run typecheck` (`tsc --noEmit`, `-p e2e`) | | exit 0 | | |
| console Vitest | 34 files | 279 | 0 | |

**Recovery, repeated.** Each binary ran five more times after its suite, and every run passed: `hearth-host` `lifecycle_recovery`, `accounts_recovery`, `filesystem_recovery`; `hearth-control` `tool_replay`, `optchat_durability`, `optchat_journal`, `multi_instance`, `p0_reconcile`, `audit_atomicity`, `thread_tools`; and `gateway_accounting` with `synthetic-provider`.

**Mutation replays: all 96 caught.** The 7 host proofs ran through `scripts/regression-mutation-check.sh` in a clean clone of the candidate. The 89 VM proofs ran in fcnest's extracted copy, each `check` in place, with an in-VM stand-in for `scripts/lima-dev.sh` (`sync` does nothing; `cargo`, `npm` and `shell` run in the copy with lima-dev.sh's environment), and with the release flags above added to a plain `cargo test`. Every check passed intact, failed with its defect applied and matched `expect`.

**Gates.** All 12 `.pre-commit-config.yaml` hooks passed over every file (`scripts/check-before-commit.sh --all`), and `gitleaks git` over the candidate's commits found nothing. Two gate fixes were needed on the way: a fixture token in `crates/hearth-host/tests/accounts.rs` that gitleaks reported as `generic-api-key`, now built with `"0".repeat(32)`; and the library's clippy `-D warnings` errors (`result_large_err` on `ModelError`, `collapsible_if` in `decide()`), fixed without changing behaviour.

**Not covered.** No physical host, and no real guest: `hearth-host` tests use fixtures inside a nested VM. No optimized build (`hearth-control` ran at `opt-level=0`). Clippy was checked for the `hearth-control` library only, not `--all-targets`. Providers stay disabled. Logs: `/Volumes/HearthVM/staging/hearth-final-evidence-20261023T191933/`.

## Native prompt boundary repair

**Prototype — native runner integration; Implemented — pure sizing/view components with scoped checks. Production-verified: no.** This continuation fixes conformance finding 6 without enabling native providers, raising frame/time/lease bounds or changing uncertain-call recovery.

### Reproduction and implementation

A dependency-free executable using the actual pre-fix `hearth-optchat` source reproduced the mismatch: its default view was fully summarized and below the ordinary view budget, so the old native preparation would not request more compaction.

| Reproduced quantity | Bytes |
|---|---:|
| Rendered default context view | 102,962 |
| Raw native prompt before JSON escaping | 103,044 |
| Existing serialized native prompt-body limit | 61,440 |

The executable failed at `complete default context exceeds native prompt admission before serialization`. Its commands used `rustc --edition=2024 --crate-name hearth_optchat --crate-type rlib` on the actual library, then compiled and ran the disposable reproduction against that library.

The source repair:

- `threads/native_runtime/prompt.rs` measures JSON-escaped string bytes through serde's serializer and a non-allocating byte counter. It reserves the fixed prompt text and the entire current human request before assigning space to history. JSON escaping has a worst case of six output bytes per input byte; the conservative view budget uses that bound. This may compact ordinary text more than necessary, but does not truncate the human request or delete history.
- `Tree::constrain_view` explicitly tightens the view budget and any active batch target, then merges only through the existing OptChat fit machinery. `Tree::restore` itself remains byte-preserving; ordinary loads are not silently re-folded. The returned change flag covers persisted parts/target changes.
- The native runner loads and saves this requested view change under its thread lock and current run lease, then uses the existing foreground summarizer, budget checks, summary provenance and uncertainty handling. It retains the final serialized-size refusal before native launch/admission. A request that cannot fit even with empty context is refused before compaction; an irreducible view that still cannot fit is refused, never sliced.
- The 60 KiB prompt-body limit and ACP transport's existing outbound frame checks remain unchanged. The transport still checks the actual session-bearing request/envelope after the guest session ID is known; the early body budget is not an assertion about an arbitrary untrusted session ID. No provider, gateway listener or guest was enabled or started.

### Exercised checks and retained red proofs

An isolated offline Cargo smoke loaded the actual private `prompt.rs` module and the actual `hearth-optchat` library and its four integration-test files. Its registry packages resolved to the same versions/checksums as canonical `Cargo.lock`; 26 archives were copied only after SHA-256 verification against that lock, and the resolved smoke graph used 21 matching registry packages. Canonical manifests/locks and the source archive cache were unchanged. No fake service, stub implementation or paid model was used.

The final command was `cargo test --locked --offline -j1 --manifest-path <owned-smoke>/Cargo.toml -- --test-threads=1`, with a private Cargo home/target, incremental/debug data disabled and the installed compiler queue wrapper retained.

| Actual source checks | Passed | Failed |
|---|---:|---:|
| Native prompt tests: restored long context, escaping/UTF-8, exact request limit/overflow | 3 | 0 |
| OptChat conformance, tree, prefix and persisted-view tests, including the new stored-batch constraint test | 21 | 0 |

Strict `cargo clippy --all-targets --locked --offline -j1 --manifest-path <owned-smoke>/Cargo.toml -- -D warnings` passed for this same focused graph. This is not full-workspace lint or a full `hearth-control` compilation.

Each of these retained mutations was also executed in a separate disposable source copy: the selected test passed intact, failed with the defect at its `expect` assertion, then its copied source was restored. The shared checkout was not mutated for red runs.

| Retained replay | Intended failure observed |
|---|---|
| `native-context-fits-the-prompt-frame` | `compacted native prompt exceeds its frame` |
| `native-prompt-budget-counts-json-escaping` | `native prompt budget must include JSON escaping` |
| `native-view-tightens-persisted-batches` | `the old batch must honor the tighter budget` |

The isolated checks executed the actual module/core tests, not the full fcnest wrapper scripts. Those wrappers are retained under `tests/mutations/` with exact nonzero test selectors and serial release-profile commands for OMP fix. ShellCheck's warning/error gate passed for all three. Read-only rustfmt check passed for all five changed Rust files. The initial formatter write was refused for two files; its reported whitespace changes were applied through the file-edit tool, not an unsandboxed formatter.

The compiler queue wrapper warned that its queue directory was inaccessible and fell back unqueued; global build serialization is not claimed. Builds were locally serial and did not evict caches. A private compiler helper reused the existing LLVM-library lookup pattern after an initial rust-objcopy lookup warning; no global configuration was changed.

All **98 retained mutation patches** applied at the final applicability check. This is not 98 executed proofs.

### Source identity and remaining handoff

Selected Rust-source SHA-256: `392dbd9b948c8d25816fdebc9478bcab5ea6171d022a436743d5125bbeeebe36`. This digest hashes the sorted UTF-8 lines `path<TAB>file_sha256<LF>` below. It identifies these five source files only, not the entire working tree or a released artifact.

| Selected source path | SHA-256 |
|---|---|
| `crates/hearth-control/src/threads/native_runtime.rs` | `e60e8bc91fe51a5767519215d96e1b3b8490a0a816af0d0ce06cdaafa148f2a2` |
| `crates/hearth-control/src/threads/native_runtime/prompt.rs` | `a53428ca0b2f6bbcf5e6341c62dfd402d4e63cbb6a7c99aeb407a92c5152e806` |
| `crates/hearth-control/src/threads/native_runtime/runner.rs` | `fcacf48eac20677e3f48757602bdcc0d3dd1bef265224f85296d4433d5bebb16` |
| `crates/hearth-optchat/src/lib.rs` | `d0a667b189c168ef89e06e9d8bdce510ef4f2f43373264f0c309f657a133d961` |
| `crates/hearth-optchat/tests/persisted_view.rs` | `694f48fb01ea09b31c90539912afd0ec2331be718f83bd48f1f6e9437fe57259` |

OMP fix still owns current-tree Linux acceptance. Include the new `threads::native_runtime::prompt::tests` library tests, `hearth-optchat` persisted-view regression, all three retained replays and the full native/control integration suite in its next source-bound results. This session did not compile or execute the changed runner's PostgreSQL transaction/full native path. The earlier source hashes do not cover this repair. Physical-host/appliance/jailer/vsock qualification, actual provider admission and production serving composition remain open; native providers remain disabled. Owned smoke caches, copies and binaries are disposable and removed after recording results.

## Combined Linux continuation — 2026-10-24

The [combined candidate receipt](../combined-native-2026-10-24/README.md) supersedes the earlier pending Linux handoff for native preparation and view persistence. Source `1b3e347` passed the full workspace (1,342 passed, 42 ignored), synthetic native/gateway checks (159 passed, 1 ignored), strict all-target Clippy and all four native-prompt defect proofs. Restored native/OptChat checks passed again. The new regression executes the actual locked transaction and cancellation before remote admission. Full vendor execution, optimized control and physical-host qualification remain open; providers stay disabled. No push or deployment occurred. Earlier dated failures, hashes and narrower source checks above remain historical records.
