# Hearth workbench and local integration factory

Implemented in the isolated `/Users/cno/hearth-wt/heartbox-standalone` candidate on `codex/hearth-workbench`, based on plan commit `7f09f66` and Phase 2 checkpoint `6818c27`. The reviewed scope includes the working-tree changes recorded in [source-sha256.json](source-sha256.json). This is local software verification, not a deployment or native host qualification.

## Delivered behavior

- **Project contracts:** bounded, isolated Python scan of `SPEC.md` and `docs/specs` Markdown, TOML metadata, source hashes, validation issues and dependency queries. Six agent tools and HTTP routes retain observations in the existing journal. Opening the console's Project specs section reads retained data; an editor explicitly refreshes through the person-bound transport.
- **Review feedback:** exact snapshot/hash/path/side/line/quote anchors, stable comment-ID retries, resolution, links to existing same-machine tasks, and recent feedback links in task details. Add feedback to message appends selected server-derived context to the current unsent draft. Sending remains an explicit existing action; task outcomes and verified publication are unchanged.
- **Local integration factory:** an existing coding agent uses MCP browser/draft tools to produce a parameterized declarative plan and generated typed wrapper. Deterministic Guardian checks run before dispatch and artifact creation. Explicit local operator approval binds an immutable artifact digest. Approved CLI/MCP execution uses no model calls. Hearth's dedicated `integration_run` uses the existing person-bound machine transport to call the generated server over MCP; it requires approval and never replays automatically. The factory command is operator-owned Control configuration, disabled by default. Public read-only GET/HEAD sites, exact origins, stable locators and bounded extraction are supported. Valid empty arrays require an inspected visible empty-state marker.

Operator guides: [project specs](../../operations/project-specs.md), [review feedback](../../operations/review-feedback.md), [integration factory](../../operations/integration-factory.md). MCP client examples are included for Codex, Claude Code and Cursor. Hearth's dedicated `integration_run` calls approved generated servers through the operator-configured guest factory. Interactive browser minting still uses an external MCP-capable client; no generic client registry or built-in minter bridge is added. No client configuration was installed.

## Verification

| Check | Executed result | Evidence |
|---|---|---|
| Spec public suite | 12 passed, 0 failed/ignored | [nul-green.log](specs/nul-green.log) |
| Review public suite | 8 passed, 0 failed/ignored | [combined backend log](control-final-combined-tests.log) |
| Existing replay-policy suite | 7 passed, 0 failed/ignored | [combined backend log](control-final-combined-tests.log) |
| Direct integration bridge | 8 passed; final argument test observes actual shell argv/decoded JSON | [combined backend log](control-final-combined-tests.log), [final focused log](integrations/bridge-rust-argv-green.log) |
| Console Vitest suite | 48 files, 412 tests passed | [ui-suite.log](ui-suite.log) |
| Integration factory Node/browser suite | 17 passed, 0 failed/skipped | [final full log](integrations/bridge-node-full-green.txt) |
| Built-console browser fixture | Desktop and phone: 2 passed; real draft → Changes → comment/task link → append feedback → return to composer; no message sent | [results](browser/results.json), [log](ui-browser-final.log) |
| Console typecheck | Passed, application and e2e TypeScript | [log](ui-typecheck-final-current.log) |
| Console build | Passed; existing large-chunk advisory remains | [log](ui-build-restored.log) |
| Control Clippy | Exit 0; 8 existing warnings, 0 in added modules | [log](control-clippy-bridge-final.log) |
| Control local build and help | Passed; current binary SHA/size recorded | [build](control-build-bridge-final.log), [binary](control-binary.json), [help](control-help-final.log) |
| Generated typed wrapper | Strict NodeNext/ES2022 typecheck passed | [current candidate declarations and consumer check](integrations/typed-wrapper-current-typecheck.txt) |
| Factory syntax/example checks | Passed | [syntax](integrations/bridge-node-syntax-green.txt), [example](integrations/empty-state-candidate-example-green.txt) |
| Auxiliary scanner cases | 8 passed; overlaps public scanner behavior, not added to suite counts | [results](specs/scanner-checks.json) |
| Parent HSM drift/shared-tree checks | Passed; shared-tree doctor 0 fatal/0 warnings; these do not qualify Hearth runtime | [drift](parent-red-squigglies.log), [doctor](parent-shared-tree-doctor.log) |
| Staged repository hooks | Passed: merge/case/large-file/JSON/gitleaks/rustfmt; skipped for no matching files: YAML/TOML/shellcheck/ledger/migration/eval guards | [hook output](hooks-final.log) |

The Rust total is 35 distinct tests; the console and factory totals are separate. Repeated runs and nested fixture calls are not added to these counts. Spec HTTP/agent tests use real private PostgreSQL with the restricted `hearth_app` serving role and an explicit local machine-command adapter. They do not qualify native Linux SSH identity/setpriv. Review HTTP tests use the restricted role with real loopback HTTP and private PostgreSQL. The local adapters are preserved under `specs/local-machine-fixture/` for evidence reproduction only: they bypass SSH authentication and must never enter a production PATH.

Final Clippy diagnostics are in existing `fleet/{cleanup,integration,worker}.rs`, `threads/fleet.rs` and `main.rs`. The owned anchor warning found in the first run was fixed. The console's jsdom canvas notices did not fail tests. No lints or hooks were weakened.

## Regression and review evidence

- Reject NUL source bytes before parsing/hashing. Two tests failed before the fix; the final 12-test suite passes and a refused refresh preserves the previous readable snapshot. [Proof](specs/nul-proof.json), [red](specs/nul-red-retry.log).
- A forged retained snapshot, mismatched captured quote and Python module shadowing are refused. [Forgery red](specs/core-forgery-red.log), [quote proof](reviews/quote-guard-proof.json), [quote red](reviews/cargo-quote-guard-red.log), [isolation proof](specs/isolation-proof.json). The quote proof predates an equivalent Clippy conditional simplification; the current review suite was rerun afterward.
- Before-side rename anchors, trailing-tab paths and header-like hunk content failed before their fixes and pass in the 14 focused UI tests included in the full 412-test run. [Rename red](rename-anchor-red.log), [header red](header-anchor-red.log), [green](ui-tests-header-fixed.log).
- Removing draft preservation failed the public asynchronous component test; source was restored byte-for-byte and the test passed. [Red](draft-preservation-red.log), [green](draft-preservation-green.log). Browser validation then passed with restored source. Earlier phone fixture attempts filled the composer behind an open sheet; the final fixture follows the real interaction and waits for sheet closure.
- A valid zero-result search failed on the original browser locator timeout. Explicit empty-state evidence fixes it while missing/hidden/conflicting state still fails. [Red](integrations/empty-state-red.txt), [contract and current validation](integrations/EMPTY_STATE_RECHECK.md).
- Removing request method/origin checks failed Guardian tests; wrong wrapper-plan binding and invalid array input bindings also have fail-first coverage. Corresponding red/green logs are retained under `integrations/`.
- The existing replay inventory initially failed (6 passed/1 failed). It now explicitly includes six reviewed read-only spec tools and pre-existing read-only `fleet_status`, whose dispatcher only reads store views/listings. Runtime classifications were not relaxed. [Original failure](replay-policy-red.log).

Spec-compliance review passed before independent quality review. Reviewers found catalog/path parsing gaps, the NUL-retention defect and empty-result timeout; each was fixed and rechecked. Final independent backend, factory/UI, dedicated bridge and spec-compliance rechecks report PASS against `7f09f66` plus these changes. Reviewers performed read-only inspection; executed test evidence is attributed above.

The dedicated bridge closes the final direct-consumer gap from the original plan. Its first two Rust tests failed before registration/dispatch existed; [red log](integrations/bridge-rust-red.log). The CLI `call` path likewise failed first; [red log](integrations/bridge-node-red.txt). Final tests use an approved server with different inputs and closed stdin; unapproved/tampered artifacts refuse execution. Cancellation proves the served child PID is gone and its browser request closed before caller exit; deadlines preserve uncertain dispatch and join work. [Bridge contract/evidence](integrations/BRIDGE_RECHECK.md), [cleanup tests](integrations/bridge-node-cleanup-green.txt). The argument test uses a test-only setsid adapter and Python recorder to validate shell argv; it does not qualify SSH/process-group identity.

## Scope and remaining gates

The dedicated built-in tool is software-tested; live guest dependencies/network and native execution remain unqualified. Interactive browser minting uses external MCP clients. Native Linux transport, Firecracker/KVM, production hosts, real external-site compatibility, login/2FA, writes, HTTP reverse engineering, automatic repair and actual Codex/Claude/Cursor client sessions were not qualified. The initial native Mac spec attempt was **8 passed/2 failed**, because `/usr/bin/setpriv` is absent; [the failure log](specs/full-native-fixture.log) is preserved. No production transport was weakened to make it pass.

The factory approval receipt is a local CLI/filesystem gate, not a remote Hearth VerifiedCandidate attestation or general browser sandbox. Equivalent local OS access can approve/forge that receipt. GET may have site-specific effects; operator site/plan review remains necessary. Runtime is model-free, while minting uses the caller's existing coding agent. No browser download, package installation, remote site access, paid inference, shared browser profile, auto-approval, remote publication, deployment or push was performed.

Review projections withhold unavailable source-derived context. Source-only manual redaction does not erase independently authored comments/messages in the raw journal; full historical redaction uses the existing broader mechanism. See the review guide for that boundary.

Only task-owned loopback fixtures and the marked private PostgreSQL cluster were started. Browser contexts, preview server and PostgreSQL were stopped/joined; test data and evidence remain. One build was interrupted by the enforced 1 GiB disk reserve before tests ran. Only superseded task-owned build artifacts were reclaimed, with hashes recorded; current binaries, source, history and shared checkout were preserved.

The whole staged `git diff --check` reports trailing whitespace/blank EOF lines in byte-preserved raw test/build output. The scoped source check excluding this evidence directory passes; raw logs were not rewritten. Repository hook configuration was unchanged.
