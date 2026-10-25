# Hearth integration and live payment qualification

Later continuation: [wallet product UI and genuine local account server](../wallet-product-ui-2026-10-25/README.md). The write-disabled preview described below is historical; ownership linking uses the real `/account/wallet` page.

Feature baseline: `509c35c`, plus the continuation containing this record. Primary checkout before integration: `/Users/cno/hearth`, branch `fix/repair-2026-10-23`, commit `9663445`, with concurrent fleet/runtime changes. All 160 initial dirty/untracked paths were preserved in `/Volumes/LaCie/HearthIntegration-20261025-509c35c/working-tree-before.tar.gz` with a SHA-256 manifest. Newer unrelated edits must be preserved using a fresh cutover audit, not restored from that older backup.

## Implemented

- Optional Privy EOA wallets behind the shared EIP-1193 provider. The browser wallet remains the default. SDK activation, login, creation, network selection, ownership linking and purchases are explicit actions. Provider changes invalidate unsubmitted x402 signatures; an already-returned MPP hash still reaches its original purchase.
- Authentication readiness is separate from wallet-list readiness. A live browser exposed a login gate that SDK mocks missed; its new regression failed before the fix. Account creation/selection still wait for the wallet list. SDK errors and profile changes preserve the chat/draft/controller.
- Opt-in `console_wallet_provider = "privy"` changes only console response CSP. Existing API/render policies and the default console policy remain unchanged. The provided public App ID is a local build setting, not an app secret or payment authority.
- Optional HTTP `X-Request-ID` uses the stable purchase UUID across challenge, persistence, paid retry and retail fulfillment. It is digest-bound; environment credentials cannot override it. Absent configuration preserves older service/request shapes.
- A bounded unpaid preflight checks configured chain/token contracts and prepares unsigned offers using an owned/joined helper. It rejects credentialed direct probes and cannot sign, settle or fulfill. Reports explicitly leave wallet ownership, upstream access and settlement unqualified.
- The combined candidate retains fleet configuration/routes/shutdown/UI and migrations 52–53 before payment migrations 54–57. Source integration and deployment are separate operations.

## Executed results

| Check | Result | Evidence |
| --- | --- | --- |
| Payment adapter suite and TypeScript | 66 tests passed; TypeScript passed | `preflight-full-sdk-green.log`, `preflight-typescript.log` |
| Preflight focused tests | Four passed; three temporary guard removals failed at intended assertions, then restored green | `preflight-final-green.log`, `preflight-guard-red-green.log` |
| HTTP request-ID regression | Original code failed at missing purchase UUID; all seven cases passed in the full SDK suite | `request-id-red.log`, full SDK log |
| Optional wallet and compact header UI | 344 tests in 41 files passed serially; 14 wallet and four header regressions passed, application/E2E TypeScript and configured build passed | `compact-wallet-tests-serial.log`, `postlogin-readiness-green.log`, `compact-controls-green.log`, `compact-wallet-build.log` |
| Final combined fleet/chat/payment/wallet UI | 360 tests in 42 files and application/E2E TypeScript passed in the integrated checkout | `final-main-tests.log`, `final-main-typecheck.log` |
| Financial handoff mutations | All 15 defects caught again after the readiness fix; metadata-loss authority regression separately proved red | `postlogin-purchase-mutations.log`, `postlogin-authority-proof.json` |
| Compact built-console browser checks | Eight layout scenarios and 36 purchase/recovery scenarios passed, with 16 explicit fixture-wallet actions and no live funds | `compact-harness-green.log`, `compact-purchase-green.log` |
| Real Privy provider | Email-entry/modal focus passed under exact CSP; authorized CUA wallet creation, restore, and Base/Tempo provider activation passed. No ownership signature or payment | `compact-privy-ui.log`, `created-wallet-qualification.json` |
| Dependency audit | Failed: console 17 high/14 moderate package findings; adapter six high package findings. Both supported fix dry runs made no version changes | `wallet-audit-initial.json`, `wallet-audit-supported-fix.json`, `payment-adapter-audit.json` |
| Staged local hooks | Merge/case conflicts, large files, JSON, secrets and Rust formatting passed. YAML/TOML/shell/ledger/migration/eval hooks skipped because no applicable staged files | `staged-hooks.log` |
| Combined Linux Rust/CSP/upgrade checks | 61 selected tests passed, including both upgrades and all four direct/retail protocol fixture journeys | `linux-qualified/README.md` |
| All-target Clippy | Failed: eight lints in concurrent fleet source; no lint suppressed or other-owned file changed | `linux-qualified/clippy-all-targets.log` |

The amount mutation initially survived because a freshly generated test quote also changed expiry after a clock tick. A one-second reproduction proved that masking behavior. The corrected test changes only amount; removing that guard now fails. This improves isolation rather than weakening production checks.

The first SDK bundle failed on 21 optional Solana peer exports. Four pinned build peers allow the Ethereum-only SDK bundle to compile; no Solana runtime support is enabled. An upstream nested viem peer warning remains documented. TypeScript alone was not treated as production-bundle acceptance.

An exFAT candidate run passed 351 tests but failed its suite on generated `._embedded-wallet.test.tsx` metadata. That is not a passing suite. The internal SSD candidate excludes AppleDouble files. Slow external dependency imports/install attempts were interrupted and retained as infrastructure evidence; pinned SSD installations replaced only private worktree dependency links. No protocol timeout was inferred from those slow imports.

## Live vendor observations

The repeatable production-helper preflight passed both direct candidates, including actual RPC chain identity and nonempty token code:

- Elfa: Base 8453, native USDC, 14,500 atomic units, x402 exact/EIP-3009.
- AIsa: Tempo 4217, USDC.e, 500 atomic units, MPP charge/push with purchase-specific HTTP request ID.

These are unsigned offers using an inert address, not ownership or settlement. Prices/receivers are observed terms that must still match a fresh offer. See `live-preflight-final.json`, the two initial vendor reports and `direct-preflight-manifest.json`.

Parallel rotated recipients and was rejected by the configured policy. CDP `/supported` required authentication (401); PayAI advertised Base exact/v2 publicly (200), but no verification/settlement request ran. Retail still needs a configured receiving wallet, actual upstream account credentials and permission for the intended resale. AIsa's terms do not establish pass-through/resale permission. [Operator runbook](../../operations/payment-qualification.md).

## Remaining acceptance and operational limits

The public Privy app, authenticated SDK session, wallet creation, restoration and provider initialization on Base and Tempo are now verified through the user-authorized computer-use flow. [Provider evidence](created-wallet-qualification.json) records a shortened address/hash; the full public address remains in local private verification artifacts. Both Base USDC and Tempo USDC.e balances were zero. A fresh production-helper preflight using that address passed both vendors without a signature or paid request. The browser's Hearth APIs were explicitly simulated and write-blocked.

Ownership signatures, actual signed/paid vendor delivery, independent settlement receipts and marked-up live MCP delivery remain unfinished. Retail also requires receiving-wallet/operator configuration, an actual upstream account and permission for its intended resale. Initial manual-run failures and approval history remain in the historical artifacts; they do not override the later successful creation.

`fcnest` was released after the other chat's verified storage/image work. Fresh serial Linux tests then passed against `2d3d076` plus the preserved fleet working tree, with all 2,752 source files byte/mode verified. Subsequent changes here are console/fixture-only; the Rust source is unchanged. The payment-only maximum-version-57 upgrade applied missing fleet migrations 52–53 and preserved an existing login/new routes. Clippy failed in eight concurrent fleet locations and did not complete. See [Linux evidence](linux-qualified/README.md).

No production deployment, external push or real payment is authorized by these fixture/discovery results. General spending, delegated/background signing, paid sessions, refunds/invoices and the broader release-readiness gates remain outside the implemented foreground composition.

## Dependency audit disposition

The console's 31 affected package records trace to five distinct advisories; these counts are graph propagation, not 31 independent defects. The adapter's six affected records trace to the same Zod advisory, with patched root Zod 4.6.7 but upstream x402 packages still requiring Zod 3. The audit is **failed**, independent of passing tests. No supported compatible update was available in either graph; package/lock hashes remained unchanged. No forced downgrade, incompatible major override or advisory suppression was applied.

[Remediation assessment](wallet-audit-remediation.md) records registry versions and declared constraints. [Reachability assessment](wallet-advisory-reachability.md) distinguishes the Node-only ws receiver, observed UUID APIs and inspected Privy schemas from the configured browser flow. It found no concrete affected email/EOA path but does not prove whole-graph exclusion; generic Zod remains in the bundle. The payment adapter processes vendor offers and its audit cannot be dismissed as an unused browser feature. A supported upstream dependency fix or deliberately tested provider/protocol replacement remains the remediation. Privy stays opt-in; these results do not qualify deployment, authentication, signing or settlement.

## Executed source cutover

The primary checkout `/Users/cno/hearth`, branch `fix/repair-2026-10-23`, fast-forwarded from `9663445` to `197b63058ddf0765788d6cef8628f5b1ca77c1e9`. This includes the foundation/broker commits, optional-wallet/preflight commit `8f479a8`, and manual-fixture fix `197b630`. The [receipt](integration-receipt.json) verifies all 235 feature paths and six reviewed merged overlaps. All 174 unrelated dirty/untracked files retained their bytes and modes during cutover, with an empty index afterward. Fresh backups and the cutover script are retained outside disposable worktrees under `/Volumes/LaCie/HearthIntegration-20261025-509c35c/`. No stale WIP snapshot was restored.

[Cutover hooks](integration-hooks.log): merge conflicts, case conflicts, large files, JSON, gitleaks, Rust formatting, guarded-table trigger review and migration registration passed. YAML, TOML, shellcheck and configuration-eval checks skipped for lack of applicable staged files. No push/deployment or pre-push claim follows.

The existing console dependency directory was preserved at `/Users/cno/Library/Caches/Hearth/console-before-wallet-01a17010`, then the verified pinned console tree was linked. Payment dependencies moved from temporary staging to `/Users/cno/Library/Caches/Hearth/payment-adapter-01a17010`. The original checkout received only an ignored, mode-600 local public App ID setting; no backend runtime configuration, app secret, running service or wallet authority was changed.

From the actual integrated checkout, application/E2E TypeScript passed, payment-adapter TypeScript and all 66 tests passed, and all 352 console tests passed with two workers. An initial full console run had one five-second timeout (351 passed); the focused ten-test wallet file and full bounded retry passed without source/test/timeout changes. See [timeout evidence](integrated-console-initial-timeout.md) and `integrated-*.log`. The successful retry does not erase the failed initial run.

## Post-login fix and compact controls

The real authenticated SDK exposed a readiness deadlock: the aggregate wallet-ready flag waited for an external-connector initialization event while external connectors were disabled. The adapter now checks resolved authenticated linked-account metadata and matching initialized embedded wallet objects. An empty resolved embedded list permits an explicit creation request; unresolved metadata/objects and removed account authority fail closed. No connector, CSP, dependency or signing policy was broadened. Fourteen wallet tests passed; three readiness cases and a metadata-loss ownership-signing guard failed the old code. [SDK diagnosis](postlogin-diagnosis.md).

The header now keeps one compact row, with persistent nonmodal Wallet, Appearance and Session panels. Runtime/workspace duplication moved into Session; Restore moved under Appearance; Stop and pending approvals remain visible. The wallet/purchase controller stays mounted across closing and profile switches. Desktop/phone browser checks retain all four harnesses. [Desktop](compact-desktop.png), [phone](compact-phone.png), [verification notes](postlogin-harness-papercuts.md).

The stable computer-use preview is `node web/console/e2e/privy-assist-server.mjs` with a configured console build. It binds only `127.0.0.1:5199`, serves fake Hearth read APIs, refuses every write and uses the exact opt-in Rust CSP. It never opens a browser, authenticates, creates, signs or pays automatically. Its intentionally running local server is an owned preview process, not production enablement.

## Final compact/readiness integration

Source fix `54e829fa2835df22f3606c56a63cb4235d667370` was fast-forwarded into the primary Hearth checkout. All 185 concurrent dirty/untracked files retained bytes and modes, and the index remained empty: [followup receipt](postlogin-ui-integration.json). The actual primary checkout then passed application/E2E TypeScript and all360 console tests in42 files with one worker. All521 Rust/Cargo source/config files from the successful Linux snapshot still matched after this console-only change: [source match](final-rust-source-match.json). No redundant Rust run or deployment is implied.

Latest staged hooks passed merge/case conflict checks, large-file checks, JSON and gitleaks. Rust formatting, YAML, TOML, shell, migration/trigger and eval hooks skipped in this console/document-only slice; earlier cutover hooks and61 actual Rust test results remain separately recorded. No push/pre-push or production enablement ran. The loopback preview is intentionally available; all other owned test/browser/compiler helpers were joined.
