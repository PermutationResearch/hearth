# Wallet product UI and genuine local account

Supersedes the write-disabled manual preview as the place to verify Hearth wallet ownership. Historical provider-creation evidence in [the earlier record](../live-payments-2026-10-25/README.md) remains scoped to that fixture.

## Changes and review

The wallet overview leads with a shortened copyable identity, selected network, actual token balance, verification status and one next action. Manage contains source, account/network selection, unlink and wallet sign-out. A single embedded account is text rather than a redundant dropdown. Explicit navigation restores focus; asynchronous SDK updates do not move it. Settings displays ownership/unlink errors immediately.

`/account/wallet` uses the real signed-in `/api/v1/me` account through the existing Shell gate and existing challenge/link handlers, independently of any team, machine or conversation. Conversation controls retain paid-tool browsing and activity. No signing, quote, transaction, recovery, unlink or server-authorization handler was changed. Account/chain metadata only drives presentation; provider login remains separate from Hearth ownership and purchase approval.

Readonly balance support covers native Base USDC and Tempo USDC.e, six decimals each. It verifies RPC network identity and never substitutes zero for failure. The injected path uses only its provider; the embedded path uses existing permitted public RPC origins. Reads are bounded, stale account/network results are discarded and refresh is explicit. Unsupported/test networks are labeled; no fiat valuation, fake performance chart or polling was added. Dependencies, Rust and CSP are unchanged.

Balance specification/quality reviews passed. Wallet specification passed; initial quality review requested focus/error fixes, then approved the corrected implementation. The account-route delta separately passed specification and quality review. [Source hashes](source-manifest.json).

## Executed checks

| Check | Result | Evidence |
| --- | --- | --- |
| Full console suite | 379 tests in 43 files passed with one worker | [log](console-tests.log) |
| Application and E2E TypeScript; configured production build | Passed | [typecheck](console-typecheck.log), [build](console-build.log) |
| Financial handoff mutations | All 15 deliberately introduced defects caught | [log](purchase-mutations.log) |
| Purchase browser regressions | 36 scenarios, 16 explicit fixture wallet actions passed; no live funds | [log](purchase-browser.log), [results](purchase-browser-results.json) |
| New wallet browser scenarios | Nine desktop/phone, light/dark, balance/error/loading/unsupported states passed; copy/settings passed; only readonly methods | [log](wallet-browser.log), [results](wallet-browser-results.json) |
| Live Privy SDK under exact Rust CSP | Initialization, email entry and focus passed; no authentication/signature submitted by this test | [log](privy-browser.log) |
| Balance regression isolation | Removing either network guard failed the intended assertion; restored copy passed | [proof](balance-proof.json), red/green logs in this directory |
| Actual production balance reader | Base 0.00 USDC and Tempo 0.00 USDC.e observed for the existing wallet; no signature/transfer | [redacted record](live-readonly-balances.json) |

Account route/copy, reconnect, runtime identity, error and focus regressions failed before the corresponding fixes, then passed in the full suite. Red logs are retained separately. An intermediate build failed on an unused test-only variable; it was removed before the passing final build. The first final-suite attempt could not write Vite's existing dependency cache under the sandbox; the authorized rerun above passed. Neither failed attempt is a passing check. JSDOM reports its existing unimplemented canvas warning.

The screenshots use deterministic mock accounts/RPC responses, explicitly including a positive token balance. They are visual evidence, not live assets or live ownership. [Desktop dark](desktop-dark-base-zero.png), [phone dark](phone-dark-base-zero.png), [desktop light](desktop-light-tempo-balance.png), [phone light](phone-light-tempo-balance.png), [Manage](desktop-dark-base-zero-settings.png).

## Real local runtime

The old preview was stopped. The built console now runs on the genuine Rust backend at `http://127.0.0.1:5199`, with dedicated persistent PostgreSQL database `hearth_wallet_ui_01a17010`, restricted `hearth_app` serving role, local Dex, real wallet-proof helper and private mode-600 runtime configuration. State/binaries/console/helper are pinned outside disposable checkouts under `/home/cno.guest/.local/share/hearth/wallet-ui-01a17010`. No payment service or fleet is configured in this environment.

All migrations through 57, including fleet 52–53, applied. Health/readiness returned 200; unauthenticated account/wallet APIs returned 401. The initial host OIDC forward reached another Hearth VM on port 15556 and produced an invalid-client error. Only this task's Dex/control services were restarted on isolated OIDC port 15557; the other instance and its forward were preserved. The corrected issuer was checked on the host before browser sign-in.

CUA completed the private local Hearth login and restored the user's existing Privy wallet on the same origin. The account page displays its real zero Base USDC balance and reaches **Ready to verify**. Automatic approval review blocked Connect wallet pending specific ownership-signing approval; no ownership signature or live payment is claimed by this checkpoint. This is a local development realm, not production deployment. See the later ownership/integration receipt for any subsequent result.

Prior dependency-audit failures remain unresolved and unchanged; [disposition](../live-payments-2026-10-25/wallet-audit-remediation.md). Live vendor settlement and marked-up MCP delivery still need configured funding, recipients, upstream accounts/resale permission and exact purchase approval. No new Rust test, Clippy, push or production rollout is implied by these console-only checks.
