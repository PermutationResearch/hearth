# Agent payments

Hearth supports foreground wallet purchases through chat and its authenticated MCP endpoint. Direct mode pays the data vendor. Retail mode pays Hearth's cost-plus price and uses the operator's existing upstream account access. Linking a wallet proves ownership; each purchase still requires the person's approval in Hearth. An external client's payment proof is evidence for the submission, not that approval.

Real Rust routing, PostgreSQL, SDK helper subprocesses and official MCP clients have been tested with ephemeral wallet signatures and local chain/vendor/facilitator fixtures. Live funds and deployment are unqualified. See [continuation evidence](../verification/universal-harness-payments/continuation.md), [protocol matrix](../verification/universal-harness-payments/compatibility.md), and [the plan](../plans/2026-10-24-universal-harness-ui-payments.md).

For live vendor/provider observations, embedded wallets and the exact remaining paid acceptance gates, see [live payment qualification](payment-qualification.md).

## Gateway configuration

Install Node 24+ and run `npm --prefix adapters/payments ci --omit=dev --ignore-scripts` in the installed source tree. Apply schema-owner migrations before serving. No wallet signing key is configured here.

```toml
[payments]
program = "/absolute/path/to/node"
args = ["/absolute/path/to/hearth/adapters/payments/src/helper-cli.ts"]

[[payments.services]]
id = "vendor-research"
name = "Vendor research"
mode = "direct"
protocol = "x402"
network = "eip155:84532"
asset = "<vendor-token-contract>"
recipient = "<vendor-receiving-wallet>"
max_amount = "20000"
url = "https://vendor.example/data"
transport = "http"
method = "POST"
rpc_url = "https://rpc.example"
```

Replace placeholders with provider terms. Amounts are integer atomic units. Full catalog/API fields: [purchase broker v1](../contracts/purchase-broker-v1.md).

Retail mode adds `wholesale_amount`, `markup_basis_points`, an operator-usable x402 `facilitator_url`, and Hearth's receiving wallet. `headers_env` names a JSON header map for existing upstream access. Resolved header secrets are not stored in quotes; rotation invalidates an old prepared request.

MPP services use their configured Tempo network/token/RPC and charge/push. Retail MPP requires `challenge_secret_env` for its server challenge key. Upstream MCP uses `transport = "mcp"` and `tool_name`; optional `resource_url` pins a logical `mcp://...` identifier without fetching it. POST accepts JSON arguments; GET accepts scalar query values without replacing fixed operator query keys. HTTPS is required; explicit `allow_loopback = true` is for fixtures.

## Wallet ownership verifier

Wallet linking defaults to disabled. The optional top-level control-plane configuration is:

```toml
[wallet_proof]
program = "/absolute/path/to/node"
args = ["/absolute/path/to/hearth/adapters/payments/src/wallet-proof-cli.ts"]
```

The operator supplies both absolute paths for the installed environment. The helper needs Node 24 or newer and the pinned `adapters/payments` dependencies (`npm ci --ignore-scripts` in that package). It performs offline EIP-191 EOA verification with viem. This is not contract-wallet verification or a payment signer. No private key is configured here. The Rust control plane supplies its stored person/domain/nonce/expiry-bound message, consumes a valid nonce once, and owns cancellation and shutdown of verifier children.

`GET /api/v1/wallets` reports whether the verifier is configured. Challenge, link and unlink APIs use existing account authentication and browser CSRF checks. Unlinking removes the active ownership link. Removing `wallet_proof` disables new linking; it is not a way to revoke an independently granted vendor/payment authority.

## Commerce and SDK boundary

The Rust `CommerceLedger` library reserves atomic integer amounts against person/thread-scoped allowances and records submission, uncertainty, settlement and fulfillment separately. It checks existing machine/thread permissions. Retried purchase identities do not produce another execution permit. Submitted or uncertain exposure remains held until trusted settlement accounting; a parsed merchant receipt alone does not establish chain settlement.

`adapters/payments` provides x402 v2 exact and MPP charge clients over HTTP/MCP. The adapter's separate purchase library contains an authorization callback, but that callback is not the gate in the shipped helper path. The broker uses Rust's durable dispatch claim before invoking the helper. Fixture evidence does not establish live settlement qualification. Never expose this adapter directly as an unauthenticated signing service.

The broker owns the fixed helper over private stdin/stdout; the helper has no wallet key. Retail commits verified unique settlement before claiming upstream fulfillment. Configured wholesale expense is separate from the customer transfer; quoted margin is not realized profit.

## Use chat and MCP

As the thread starter, link a wallet, open Payments, choose a service/payer, request a quote and approve its terms. Recover payment submits the saved public MPP hash after reload without another wallet action. Finish paid access resumes only already-settled, unclaimed retail fulfillment. Claimed vendor calls are never replayed automatically.

External clients use `POST /mcp/{thread_uuid}` with a Hearth bearer session. Discovery is uncharged. Tool arguments are `{purchase_id,wallet_id,arguments}`; keep the UUID across retries. The first call quotes the purchase and returns no payment challenge. The person approves it in Hearth (`POST /api/v1/purchases/{id}/approve`; the Payments panel also asks the browser wallet to pay at once). A retry then returns the challenge to pay, or the finished result if the person already paid. Standard x402/MPP metadata carries proof and receipt. Direct and retail services share the broker and account/thread checks.

Live vendor/wallet/facilitator qualification remains a release gate. Paid sessions, delegated/background spending, automatic refunds, invoices and broader vendor OAuth remain unfinished. No live transfer or deployment occurred.

## Reproduce local checks

From the candidate root, with dependencies installed:

```sh
npm --prefix web/console run typecheck
npm --prefix web/console test
npm --prefix web/console run build
npm --prefix adapters/payments run typecheck
npm --prefix adapters/payments test
npm --prefix adapters/payments run test:mutations
npm --prefix adapters/payments run test:handoff-mutations
npm --prefix web/console run test:purchase-mutations
```

In disposable Linux, install the pinned production SDK dependencies, set `HEARTH_TEST_NODE` to an absolute Node24+ executable, and set `HEARTH_TEST_DATABASE_URL` to PostgreSQL where tests may create databases. Use `HEARTH_TEST_DATABASE_ROLE=hearth_app` for serving-role coverage, then run:

```sh
cargo test --offline --release -j1 --config profile.release.package.hearth-control.opt-level=0 -p hearth-control \
  --test it_access --test it_providers -- \
  ui_profiles:: commerce_policy:: commerce_ledger:: wallet_links:: \
  purchase_broker:: purchase_gateway_e2e::
cargo clippy --offline --release -j1 --config profile.release.package.hearth-control.opt-level=0 -p hearth-control --all-targets -- -D warnings
```

Use the existing per-file hook wrapper before committing. The UI browser fixtures `web/console/e2e/harness-ui-fixture.mjs` and `web/console/e2e/purchase-ui-fixture.mjs` check the built console; the purchase fixture uses the real SDK helper and offline wallet signatures with mocked API authority and local chain/vendor fixtures. They are not live-payment or real-provider smoke tests. Do not sync an isolated test snapshot over a shared checkout or deploy these sources to the live Hearth VM as part of verification.
