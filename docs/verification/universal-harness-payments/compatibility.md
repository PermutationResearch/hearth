# Hearth payment SDK compatibility — 2026-10-24

> Continuation: the composed Rust broker, foreground wallet handoff and both direct/retail HTTP/MCP flows are now implemented and tested with local fixtures. The original spike matrix below records the earlier checkpoint; see [current continuation evidence](continuation.md) and [helper qualification](helper-handoff.md) for current capabilities and limits. Live financial qualification remains open.

Candidate: `codex/universal-harness-payments`, based on Hearth `96634453121474995b39aaeba02ce9e2e0688229`. This is local, deterministic SDK evidence, not a deployed payment service or financial settlement qualification.

## Pinned dependencies

| Package | Version |
| --- | --- |
| `mppx` | 0.15.0 |
| `viem` | 2.57.11 |
| `@x402/core`, `@x402/evm`, `@x402/fetch`, `@x402/mcp` | 2.28.0 |
| `@modelcontextprotocol/sdk` | 1.32.2 |
| TypeScript / Node types | 7.0.2 / 24.19.1 |

Versions were resolved from public npm metadata in this session and pinned in `adapters/payments/package.json` and its lockfile. Dependencies were installed with lifecycle scripts disabled on `/Volumes/LaCie/codex-hearth-universal-deps`, with the npm cache on that volume. Local verification reused the existing installed TypeScript compiler and Node type definitions; no root-volume dependency installation or macOS Rust build ran. Rust checks ran in the Linux build VM. The package-local `node_modules` symlink is ignored.

## Compatibility matrix

| Capability | Implemented seam / evidence | Qualification limit |
| --- | --- | --- |
| x402 v2 exact HTTP on Base Sepolia / USDC | Official client and ExactEvmScheme create real offline EIP-712 signatures; official header codec and a local merchant fixture preserve exact body/recipient/amount | No real facilitator, RPC, token transfer, mainnet or merchant settlement tested |
| x402 v2 exact MCP | Official MCP error and metadata helpers round-trip the payment and receipt | Direct envelope callback fixture; live MCP transport and OAuth/account flow remain unqualified |
| MPP Tempo charge HTTP | Official `preparePayment` selects without signing; one explicitly authorized credential creation and one paid retry; official receipt codec | Credential signer is a mock implementing the official Tempo method schema; nonzero Tempo transaction signing/settlement remains unqualified |
| MPP Tempo charge MCP | Official MCP transport handles JSON-RPC payment errors, credential metadata and receipt metadata | No live MCP server, chain transaction or vendor account authentication tested |
| MPP sessions | Official JSON channel store round-trips deposits/cumulative amounts above JS safe integer and uncertain-top-up state across re-created stores; payer/signer namespaces isolated | Serialization/storage seam only. Open/top-up/vouchers/close/refund and durable host-crash recovery NOT qualified. Paid session requests are rejected by the charge-only drivers |
| Retail MCP | Official x402 resource server and paid-tool wrapper advertise exact integer cost-plus price, block unpaid execution, call the upstream handler once and return the local facilitator receipt | Facilitator verification/settlement is a local fixture. Hearth authentication, durable ledger/reservations, vendor terms, refund policy and HTTP/MCP serving composition remain prerequisites |
| Foreground wallet | Driver accepts a configured SDK client after a mandatory authorization callback; browser connector and server ownership-link flow have separate deterministic tests | Real extension prompts, contract wallets and foreground payment signature handoff remain unqualified; ownership linking grants no spending authority |
| Delegated/background wallet | No public signer API or socket is exposed | Tempo key publishing/revocation and any x402 delegation/custody choice remain unqualified |

## Signing and retry contract

`purchase.ts` binds a frozen quote to request/offer digests, amount cap and expiry. The caller-supplied authorization gate is mandatory, idempotent, and runs before credential creation and again after it, immediately before paid submission. It checks authority only, never creates another reservation. It is the integration seam for Rust's durable authority and reservations, not an independent authentication implementation. Both MCP drivers bind the service request URL and tool arguments; x402 additionally checks the exact configured MCP resource URI. A prepared purchase can submit only once in its process; a thrown error after submission becomes `uncertain` and cannot be resubmitted through that object. A replacement 402 is returned as failed fulfillment without creating another signature.

`x402.ts` and `mpp.ts` manually prepare/pay through the official SDKs. They do not enable an unrestricted auto-payment fetch wrapper. Protocol-parsed receipts are returned as merchant evidence; they do not independently establish chain settlement. Rust must durably journal intent and reconcile external effects. No exactly-once network execution guarantee is claimed.

`merchant.ts` wraps the official x402 paid-MCP handler only; MPP retail serving is not implemented or qualified. Its mandatory identity/admission callback runs before any SDK verification/settlement effect. `pricing.ts` computes cost-plus markup on integer atomic amounts, rounding up once. Publishing offerings, upstream credentials and commerce ledger mutations remain Rust responsibilities.

## Offline wallet proof helper

`wallet-proof.ts` exports `verifyEoaWalletProof(input): Promise<boolean>`. `wallet-proof-cli.ts` is a joinable Node 24 subprocess:

```sh
node src/wallet-proof-cli.ts
```

It reads one JSON object from stdin containing `message`, `address`, and `signature`, and emits exactly one JSON line `{ "valid": boolean }` without logging submitted material. The CLI accepts at most 16,384 input bytes. Malformed addresses, messages, signatures or oversized requests return `valid:false`. Tests use real offline `signMessage` signatures and also reject the wrong message/address/signature. Oversized-input coverage uses an otherwise valid proof with excess padding, so removing the limit makes the test fail.

This is EIP-191 EOA recovery only: no RPC, private-key input, ERC-1271 contract verification, wallet connection, nonce consumption or spending grant. Contract-wallet verification remains unqualified. Rust must generate the exact nonce/domain/person/expiry-bound message, retrieve that expected message when checking the proof, and atomically consume its nonce. Passing a caller-selected arbitrary message to this verifier does not establish a Hearth account link.

## Verification

From `adapters/payments`:

```sh
npm run typecheck
npm test
npm run test:mutations
```

The first purchase and wallet-proof test runs failed because their implementation modules did not exist. Nine replayable guard-removal checks now prove failures for quote binding, mandatory authorization, amount caps, expiry after an async authorization wait, at-most-once submission, MCP resource binding, EOA proof verification, the CLI input bound, and response-body cleanup. The mutation runner copies only this adapter into a temporary directory and never changes shared source.

The original session fixture's typecheck failed because its TIP-1034 descriptor omitted `operator`; the corrected descriptor includes all required fields. No typecheck was bypassed or weakened.

Executed outcomes after the response-ownership correction: `npm run typecheck` passed; `npm test` passed 25/25 tests, including expiry/revocation after delayed credential creation, x402 MCP resource binding, the offline wallet proof/CLI, and cancellation of malformed challenge/receipt bodies in both HTTP protocols; `npm run test:mutations` caught all 9 deliberately removed guards. Package/lockfile version agreement passed. No networked or real-money smoke test was run. P0.2's full paid-session and signing/settlement acceptance remains open despite the successful protocol-envelope tests.

An intermediate test process read the previous MCP call signature while the URL-binding change was being saved and reported `config.methods.flat is not a function`. The subsequent stable 19-test rerun passed before the wallet-helper and cleanup tests were added. The intermediate failure was not treated as passing evidence.

Quality review found that SDK parsing could throw before response cancellation. Four public `ReadableStream.cancel` regressions failed on the original paths, then passed after both drivers adopted `response.ts` ownership: an awaited reader callback in `try/finally` consumes the body or cancels it when still unconsumed. Receipt parse failure stays an uncertain purchase with no second signed request. Existing success tests retain the complete returned body.

## Primary references

- [Official x402 MCP integration](https://docs.x402.org/guides/mcp-server-with-x402)
- [MPP prepared-payment / x402 compatibility](https://mpp.dev/guides/use-mpp-with-x402.md)
- [MPP MCP transport](https://mpp.dev/protocol/transports/mcp.md)
- [MPP delegated spending](https://mpp.dev/guides/managing-agent-spend.md)
- Exact installed package declarations/source were inspected for SDK 0.15.0 / 2.28.0 behavior; notably prepared payments create a credential at most once, while automatic MCP wrappers may attempt multiple payments.
