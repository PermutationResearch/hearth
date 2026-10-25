# Agent payments implementation checkpoint

This candidate contains a universal chat UI, wallet ownership links, a durable commerce core, and deterministic payment SDK adapters. It is not a deployed paid-tool service. Linking a wallet does not enable spending; the UI says **Spending unavailable**.

See [implementation evidence](../verification/universal-harness-payments/implementation.md) and [protocol matrix](../verification/universal-harness-payments/compatibility.md) for executed checks and unqualified capabilities. The ordered backlog remains in [the implementation plan](../plans/2026-10-24-universal-harness-ui-payments.md).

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

`adapters/payments` provides x402 v2 exact and MPP charge clients over HTTP/MCP. Each purchase requires an authorization callback before credential creation and immediately before paid submission. The callback must be composed with Rust's authenticated durable authority; its plain execution-permit fields are not bearer credentials. Never expose this adapter directly as an unauthenticated signing service.

The x402 MCP merchant adapter calculates integer cost-plus prices and requires identity/admission before SDK payment effects. Its upstream handler and facilitator are test fixtures in current evidence. The ledger's general purchase records do not yet implement retail customer receivables, wholesale expense reconciliation or refunds.

Remaining implementation gates are the protected helper/driver composition, catalog and purchase broker, foreground payment signature handoff, purchase/receipt UI, direct-vendor end-to-end journey, public paid MCP serving, MPP retail/session lifecycle, and selected live-vendor qualification. Background spending has no configured signer. Keep these paths disabled until their acceptance tests pass; do not substitute a wallet ownership signature for spending authorization.

## Reproduce local checks

From the candidate root, with dependencies installed:

```sh
npm --prefix web/console run typecheck
npm --prefix web/console test
npm --prefix web/console run build
npm --prefix adapters/payments run typecheck
npm --prefix adapters/payments test
npm --prefix adapters/payments run test:mutations
```

In the designated disposable Linux environment, set `HEARTH_TEST_DATABASE_URL` to a PostgreSQL where tests may create databases, then run:

```sh
cargo test --offline --release -j1 --config profile.release.package.hearth-control.opt-level=0 -p hearth-control \
  --test ui_profiles --test commerce_policy --test commerce_ledger --test wallet_links
cargo clippy --offline --release -j1 --config profile.release.package.hearth-control.opt-level=0 -p hearth-control --all-targets -- -D warnings
```

Use the existing per-file hook wrapper before committing. The UI browser fixture `web/console/e2e/harness-ui-fixture.mjs` checks a built console against mocked APIs; it is not a live payment or real-provider smoke test. Do not sync an isolated test snapshot over a shared checkout or deploy these sources to the live Hearth VM as part of verification.
