# Wallet purchases and paid MCP continuation

Candidate: `/private/tmp/hearth-universal-implementation`, branch `codex/universal-harness-payments`. Reviewed baseline: `4c29a46a122c10666602451d14592706dc9ea68b` plus the continuation working tree. The original `/Users/cno/hearth` checkout's unrelated fleet changes and migrations were preserved. This record supersedes the unfinished foreground-purchase statements in the historical [foundation checkpoint](implementation.md).

## Implemented behavior

- The authenticated Rust purchase broker exposes a configured service catalog and personal, thread-scoped quote/approve/submit/status/cancel APIs. Immutable terms, one-purchase allowances, submission claims, settlement uniqueness and fulfillment claims are durable PostgreSQL state. Migration 0057 extends the existing append-only commerce records.
- A supervised Node 24 helper implements `prepare`, `execute` and `fulfill` over bounded private stdin/stdout. It uses the pinned official SDKs and has no wallet key. Cancellation and shutdown stop and join helper children. Private prepared material and upstream credentials are excluded from public views.
- The universal chat's fixed Payments control supports explicit EOA wallet consent, x402 EIP-3009 typed-data signing and MPP Tempo single TIP-20 push transfers. Account, chain, amount, recipient, expiry and permitted wallet methods are checked before invoking the wallet. Profile changes cannot trigger signing.
- Direct mode pays the configured data vendor. Retail mode charges the frozen wholesale-plus-markup amount, independently verifies customer settlement, then uses the operator's configured upstream account access. The wholesale expense and quoted margin are accounting values; they are not evidence of a second vendor transfer or realized profit.
- The account-authenticated `/mcp/{thread}` endpoint serves both direct and retail catalog tools, with official x402/MPP challenge, credential and receipt metadata. Discovery is uncharged. Clients retain the same purchase UUID across payment retries; changed arguments and another account/thread cannot reuse that purchase.
- Known MPP transaction hashes survive reload and navigation, scoped to person/thread/purchase. Recovery submits only the same public hash. Authorization signatures are not persisted. Settled, unclaimed retail access can resume without payment; claimed vendor calls never replay automatically.
- Verified settlement remains distinct from delivery. Direct receipt, settlement and known outcome commit atomically. A post-payment vendor connection/body failure retains its verified receipt with uncertain fulfillment. MCP reports settled payment separately from uncertain purchase status. Armed MPP transfers remain accountable after expiry or wallet unlink without granting new spending.

Configuration, supported methods and reproduction commands are in the [operator runbook](../../operations/agent-payments.md) and [cross-layer contract](../../contracts/purchase-broker-v1.md). Source SHA-256 values are recorded in [current-source-manifest.json](current-source-manifest.json).

## Executed verification

| Check | Result | Evidence |
| --- | --- | --- |
| Selected Linux PostgreSQL/Rust integration tests under `hearth_app` | 47 passed, zero failed/ignored | [final-linux-tests.log](final-linux-tests.log) |
| Actual broker, Node helper, offline EOA proof/signature and official MCP client | One test covers eight journeys: browser/API and MCP × direct/retail × x402/MPP; included in the 47 | [gateway test source](../../../crates/hearth-control/tests/purchase_gateway_e2e.rs), final Linux log |
| All-target `hearth-control` Clippy, `-D warnings` | Passed | [final-linux-clippy.log](final-linux-clippy.log) |
| Rust documentation build | Succeeded with five existing private-link warnings outside the edited scope | [final-linux-doc.log](final-linux-doc.log) |
| Console suite and application/E2E TypeScript | 326 tests in 39 files passed; both TypeScript checks passed | [final-console-tests.log](final-console-tests.log) |
| Console production build | Passed; existing chunks-over-500-kB warning remains | [final-console-build.log](final-console-build.log) |
| SDK adapter suite and TypeScript | 55 tests passed; TypeScript passed | [final-adapter-tests.log](final-adapter-tests.log) |
| Built-console Chrome payment fixture | 36 scenarios passed across desktop/phone, light/dark and four layouts; 16 explicit wallet actions and four reload/hash recoveries | [output](final-browser.log), [results](payments-results.json), [phone](payments-phone-light-workbench.png), [desktop](payments-desktop-dark-claude-style.png) |
| Required staged-file hooks | Passed: merge conflicts, case conflicts, large files, JSON, gitleaks, rustfmt, guarded-ledger columns and migration numbers. Skipped: YAML, TOML, shellcheck and eval-verdict (no applicable files) | [final-hooks.log](final-hooks.log) |
| Temporary-copy guard removals | All 9 adapter, 11 helper and 15 UI defects caught | [adapter](final-adapter-mutations.log), [helper](final-helper-mutations.log), [UI](final-ui-mutations.log) |

The Chrome fixture uses the production built UI and SDK helper with mocked in-memory API authority. It does not exercise PostgreSQL; the separate Linux gateway test above covers that boundary. It checks consent amount/recipient visibility and contrast, wallet actions, reload recovery without a second wallet action, layout draft preservation and viewport overflow. Drafts are preserved across profile changes, not browser reload.

The Linux test command selected `commerce_ledger` (10), `commerce_policy` (5), `purchase_broker` (17), `purchase_gateway_e2e` (1), `ui_profiles` (6) and `wallet_links` (8). It used `--offline --release -j1 --config profile.release.package.hearth-control.opt-level=0`; this is the existing faster per-package test setting. Node was `/home/cno.guest/.nix-profile/bin/node` (24.21.0). Test dependencies were installed only in the isolated candidate, never synced over the shared guest checkout.

Regression evidence includes red/green tests for durable MPP arming, post-settlement unclaimed retail recovery across restart, accounting an armed transfer after unlink, atomic direct outcomes, expired MCP handshakes and preserving known settlement after vendor I/O or credential resolution fails. The helper and UI mutation runners change disposable source copies, not the shared source. Earlier red logs are retained alongside the final green outputs; see [helper handoff](helper-handoff.md) for their chronology.

Source-only `git diff --cached --check` passed. The complete staged diff reports trailing whitespace/blank EOF lines in preserved generated logs (`final-console-build.log`, `helper-mpp-connect-expiry.log`, `helper-mpp-vendor-failure.log`, `helper-postpayment-io.log`). Those captured outputs were left intact; no source whitespace error or commit-hook failure is being excused.

The first final console invocation failed before tests with sandbox `EPERM` writing Vite's cache through the existing dependency symlink. The explicitly authorized-access rerun above passed; the startup error was not counted as a test pass. The initial SDK fixture listener encountered a similar sandbox restriction, recorded in [papercuts](papercuts.md).

## Review and qualification limits

Separate backend, helper and UI specification/quality reviews approved their corrected scopes. A final read-only integration review approved the API/helper/UI/MCP composition, independently ran `git diff --check`, and inspected the broker/gateway evidence. Reviewer approval is not counted as an additional runtime test.

The build VM `fcnest` completed the final Linux checks. Its earlier sandbox-only Broken report and distinct confirmed OOM repair are recorded in the foundation checkpoint. Two later idle shutdowns were orderly systemd poweroffs; [previous-boot output](broker-vm-previous-boot.log) does not identify their initiator or establish a crash. No permanent cause or availability guarantee is claimed.

Local merchant/facilitator/RPC fixtures fabricate chain receipts and transaction state. Offline ECDSA signatures and official protocol/client codecs are real. These results do not qualify actual extension prompts, live vendors, facilitator availability, chain finality or financial settlement. No real funds, deployment, production enablement, push or merge occurred. Full workspace tests were not run.

Supported scope is foreground EOA x402 exact/EIP-3009 and MPP single nonzero Tempo push charge. Paid sessions, unattended/delegated spending, Permit2/contract wallets, refunds/invoices, broader vendor OAuth and live provider/wallet qualification remain open roadmap items. Actual vendor terms, permitted resale, accepted token/RPC and facilitator must be configured and qualified before live use.
