# Live payment qualification

Continue from the fixture acceptance in [agent-payments.md](agent-payments.md). Track unsigned discovery, wallet ownership/signing, settlement and vendor delivery separately.

## Unpaid preflight

```sh
npm --prefix adapters/payments run qualify:preflight -- \
  --manifest ../../docs/verification/live-payments-2026-10-25/direct-preflight-manifest.json \
  --out /absolute/path/to/live-preflight.json
```

Use Node 24 with pinned dependencies. The manifest contains public vendor terms and quote-sized caps. Omitting `wallet_address` uses an inert diagnostic address. This tool reads RPC state and prepares unsigned offers; it cannot approve, sign, submit, settle or fulfill a purchase. Direct entries with account credentials are refused because an API key may itself authorize billed use. Reports never contain private prepared material or signing parameters. See the [tool README](../../adapters/payments/qualification/README.md).

An offer must match the configured token, recipient and cap. A rejection is a qualification result, not permission to remove a binding. Preflight quotes expire and must not be reused as payment instructions.

## Initial live candidates

On 2026-10-25, the production helper prepared Elfa's default trending-token GET offer using x402 exact on Base for 14,500 USDC atomic units. Adding query parameters caused its challenge resource to omit them; only the no-query request passed. [Elfa x402 documentation](https://docs.elfa.ai/get-started/x402/).

AIsa's Brave suggestion offer prepared using MPP Tempo charge for 500 atomic units. Its OpenAPI asks clients to preserve `X-Request-ID` on payment retry. Configure HTTP `request_id_header = "X-Request-ID"` to bind that header to the stable purchase UUID. Hearth persists it with the prepared request, includes it in the approved request digest and rejects credential-header overrides. Actual paid-retry behavior still needs qualification. [AIsa OpenAPI](https://api.aisa.one/openapi.json).

Parallel rotated receiving addresses across unpaid requests and was rejected by the pinned-recipient policy. Observed Exa extensions/pull mode, Alchemy absent expiry and Firecrawl sponsorship/machine-token modes remain outside the supported scope.

## Embedded wallet selection

Privy is the first optional embedded provider. Its developer tier is free for 0–499 monthly active users, including 50,000 monthly signatures; the next user tier is $299/month. Openfort is a lower-cost candidate for larger user counts with limited activity: 2,000 free operations, then $0.01 per operation. Wallet creation, signing and broadcasting are separately metered. Pricing checked 2026-10-25; recheck before selecting a paid plan. [Privy](https://www.privy.io/pricing), [Openfort](https://www.openfort.io/pricing).

Use the optional public `VITE_PRIVY_APP_ID` browser setting and opt-in top-level server `console_wallet_provider = "privy"` (before TOML table sections). The server policy permits Privy's auth iframe/API, Cloudflare Turnstile and four explicit Base/Tempo RPC origins. Privy's styled UI requires inline styles in that opt-in console policy. The default console policy remains strict. Configure email-only embedded EOA wallets; if CAPTCHA is enabled, use Turnstile. Other login, funding, custom-domain and captcha modes need separate qualification. [Privy CSP guidance](https://docs.privy.io/security/implementation-guide/content-security-policy).

Provider login does not replace Hearth login or its ownership challenge. App secrets/private keys never belong in browser configuration. Wallet activation, creation, network switching and signing require explicit user actions. Existing external wallets remain available. Openfort is a pricing alternative, not an implemented or qualified adapter.

Qualify Base EIP-712 signatures separately from Tempo transaction estimation/encoding/broadcasting. EVM compatibility alone does not prove Tempo support. Exercise account/network changes, ownership linking, cancellation, logout, changed terms and known-hash reload recovery. Profile changes must never prompt a wallet.

## Marked-up MCP access

Retail pays Hearth's configured recipient, verifies customer settlement, then accesses a separately configured upstream account. Do not point wholesale fulfillment at another unpaid 402 endpoint. Supply an upstream account and permission for the specific integration/resale. AIsa's published terms restrict service-bureau/pass-through and resale use; its direct-payment observation is not retail permission. [AIsa terms §2.5](https://aisa.one/terms), [Parallel customer terms §2](https://parallel.ai/customer-terms).

Wholesale expense and quoted margin exclude network, facilitator, wallet-provider and allocated subscription costs unless the operator includes them. They are not proof of a second vendor transfer or realized profit.

CDP's unauthenticated `/supported` returned 401; its authenticated client requires credentials unavailable to the current URL-only helper. PayAI's public `/supported` returned 200 and advertised Base exact/v2. Its shared lane remains subject to free-credit/authentication policy. Neither observation qualifies settlement. [CDP facilitator](https://docs.cdp.coinbase.com/x402/seller/facilitator), [PayAI authentication](https://docs.payai.network/x402/facilitators/authentication).

MPP retail needs Hearth's receiving address, accepted Tempo token/RPC and private `challenge_secret_env`. It needs no x402 facilitator. Both rails still require upstream credentials and a successful delivery result.

## Paid acceptance

Use a real Hearth account/thread and linked wallet. Before approval, record exact recipient, network, token, amount, expiry, wallet fees and purchase UUID. The user approves the specific wallet request; a preflight quote or sentinel address cannot authorize it.

For each rail, exercise direct and retail through chat and an official MCP client. Retain independent chain evidence, protocol receipt, vendor result, purchase/fulfillment states and ledger entries. Retry the same UUID to prove no extra payment/execution. Verify wallet rejection and recovery of a known hash without rebroadcast. Keep funds bounded to the approved transaction; those tests do not authorize general spending.

## Combined migrations

Run combined migrations before serving, even on a payment-only database already reporting maximum version 57: fleet migrations 52–53 may be missing. Maximum version alone does not detect that gap. Preserve schema/commerce history. The [disposable integration probe](../verification/live-payments-2026-10-25/integration-upgrade-probe.rs) exercises this history.

For an authorized computer-use session, `node web/console/e2e/privy-assist-server.mjs` serves a stable loopback preview from `HEARTH_PRIVY_UI_DIST` (default `/private/tmp/hearth-privy-console-dist`). Hearth data is simulated and every write returns403, so this preview can qualify provider authentication/creation/network selection but cannot link a wallet or pay. Stop it normally with Ctrl-C. Never treat its fake person/thread as a real Hearth principal.

## Real account wallet verification

Use `/account/wallet` on the genuine Hearth server to link ownership. It uses the signed-in Hearth account and does not require a team, machine or conversation. Embedded-provider login restores the wallet; **Use this wallet** activates its account/network; **Connect wallet** requests a separate Hearth ownership signature. A verified link does not authorize a purchase. Conversation payment controls still govern each paid request.

The write-disabled qualification preview is unsuitable for this step. If it reports “Hearth writes are disabled,” keep its guard intact and switch to the real authenticated backend with PostgreSQL, OIDC and the wallet-proof verifier configured. Preserve the browser origin when restoring an existing provider session. Check both the guest listener and the host forwarding destination: an occupied host OIDC port may silently lead to another instance and an invalid-client error. Use an isolated free port without stopping another instance.

Keep development credentials and runtime configuration outside disposable checkouts in private files. Leave payment services unconfigured when qualifying ownership alone. Check the ownership message before approval, then confirm the link survives an actual account-page reload. A successful fixture POST or provider login is not ownership evidence. [Executed wallet UI and local-server checks](../verification/wallet-product-ui-2026-10-25/README.md).
