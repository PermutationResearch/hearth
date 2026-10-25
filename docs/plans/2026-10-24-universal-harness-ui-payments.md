# Hearth universal harness UI and agent payments implementation plan

Date: 2026-10-24. Version: 1.1. Status: implementation in progress, authorized by the owner on 2026-10-24. Financial transactions and production enablement remain gated.

**Goal:** Make Hearth a persistent agent workspace whose chat can transform into different harness interfaces while supporting wallet-funded x402 and MPP purchases, marked-up MCP access, and direct payments to data vendors.

**Target repository:** `/Users/cno/hearth`. Keep Hearth implementation out of Company OS. All paths below are relative to Hearth unless marked otherwise.

**Completion:** The same real thread works in the bundled Hearth, ChatGPT-style, Claude-style, and workbench profiles; a person can create a new layout by describing it; paid tools work through both payment protocols; receipts distinguish the vendor, merchant, platform fee, and outcome; closing or changing the UI neither changes authority nor loses durable work.

## 1. Grounding and boundaries

Inspected local HEAD `96634453121474995b39aaeba02ce9e2e0688229` and the working-tree files as present on 2026-10-24. The checkout has concurrent dirty and untracked work. This is a planning baseline, not a frozen release candidate or a claim that current tests pass.

| Existing surface | Evidence | Consequence for implementation |
| --- | --- | --- |
| React/Vite console with thread tabs, timeline, composer, approvals and changes | `web/console/src/pages/ThreadView.tsx`, `components/Shell.tsx`, `routes.tsx` | Extract reusable chat components and add profile composition. Preserve the existing route and behavior first. |
| SSE live projection and pure journal folding | `web/console/src/useThreadEvents.ts`, `threads.ts` | Every UI consumes one conversation projection. Do not create independent histories per profile. |
| AHP projection derives committed actions from the journal; SSE also carries provisional text | `crates/hearth-control/src/ahp_host/project.rs` | Extend existing projections. Retain the difference between provisional output and recorded outcomes. |
| Provider registry supports built-in, Codex and Claude bindings and qualified capabilities | `crates/hearth-provider-registry/src/lib.rs` | Presentation can change freely; execution binding changes use existing successor/rebinding semantics. New runtime integrations require adapters and qualification. |
| MCP configuration/catalog/protocol primitives exist in the lifted agent crates | `crates/agent/tools/src/mcp_{config,host,protocol}.rs` | These are building blocks, not proof of an already connected paid-MCP product. Add the governed connection and execution path. |
| Model gateway has scoped grants and reserve/settle accounting | `crates/hearth-control/src/gateway_{grants,accounting}.rs` | Reuse scope/authorization patterns. Add commerce accounting separately from model token usage. |
| Billing currently produces statements and takes no payments | `crates/hearth-control/src/billing.rs`, `docs/operations/billing.md` | Payment collection, vendor purchasing, retail charges and reconciliation are new work. |
| PostgreSQL authority, person-bound guest work, ZFS storage and uncertain-never-replay | `docs/ARCHITECTURE.md` | Payment helpers remain in the trusted gateway boundary. No signer or vendor credential enters a guest or model context. |
| Existing readiness and physical-host gates remain open | `docs/plans/implementation-completion.md` | This expansion plan does not clear C02–C15 or enable native providers. Commercial rollout requires applicable readiness gates. |

External reference: [Nanocode getting started](https://nanocode.xyz/docs/introduction/getting-started), [TypeScript runtime](https://github.com/gakonst/nanocode-ts), [Cloudflare application](https://github.com/gakonst/nanocode-cloudflare-durable), and [ChatGPT-style demo](https://nanocode.xyz/cloudflare/chatgpt). Source inspection shows a custom UI, durable Cloudflare sessions, Tempo access keys and MPP-funded MCP/HTTP requests. Borrow the composition and payment patterns; retain Hearth's own runtime and storage ownership.

### Scope

Include transformable presentation, profile authoring/import/export, qualified runtime capability selection, wallet linking, spending authorization, paid MCP/HTTP execution, direct vendor payments, operator-owned marked-up tools, receipts, and account billing records.

Keep existing OIDC login for the first release: sign in, then link a wallet. Wallet-only account creation, anonymous public chat, card checkout, automatic foreign-exchange/bridging, arbitrary downloaded UI code, a public seller marketplace, and automatic multi-seller payouts are later work. A wallet-linked user is still an ordinary Hearth person with explicit machine grants.

Model inference remains an independent cost and configuration. A connected data-payment wallet neither unlocks a model subscription nor changes who pays for inference. Use supported API/self-hosted routes and qualified native-provider interfaces.

## 2. Product architecture: three independent choices

1. **Experience profile:** appearance, layout tree, composer controls, timeline presentation and tool/artifact renderers.
2. **Execution binding:** existing Hearth provider binding, model route, workspace and effective capabilities.
3. **Commerce policy:** payer, budget, allowed services, payment protocols, merchant and fee schedule.

```mermaid
flowchart TB
    profile[Experience profiles and layout editor] --> shell[Shared chat controller and Hearth control strip]
    shell <--> api[Existing authenticated REST and SSE; AHP projections]
    api <--> control[Hearth control plane and PostgreSQL journal]
    control --> registry[Qualified harness and model bindings]
    registry --> guest[Existing person-bound workspace execution]
    control --> broker[Purchase broker and commerce ledger]
    broker --> adapter[Private payment protocol helper in gateway boundary]
    adapter --> resale[Hearth-owned paid MCP services]
    adapter --> direct[External paid MCP and HTTP vendors]
    broker --> credentials[Protected signer and vendor credential references]
```

Keep the current REST/SSE transport for the console. Do not replace it with AHP merely for this feature. Extend AHP with compatible references/fallback descriptions for paid operations so external clients do not lose important state.

### Proposed decisions

| ID | Decision |
| --- | --- |
| UH-01 | Universal presentation means a versioned layout tree and renderer registry, rather than a fixed theme switcher. |
| UH-02 | Ship four bundled profiles: `hearth`, `chatgpt-style`, `claude-style`, `workbench`. They are Hearth interfaces with familiar layouts and Hearth branding. |
| UH-03 | Profiles can change during a run. They cannot select executables, mutate permissions, alter merchant addresses, or grant payment authority. |
| UH-04 | All profiles share one chat controller and journal projection. Unknown events have a readable generic fallback. |
| UH-05 | Profile customization is declarative in v1. New trusted renderer components can be added through a reviewed build-time registry. No remote JavaScript loader. |
| PAY-01 | Rust owns commerce policy, reservations, purchase identity and journal effects. A small private TypeScript helper uses maintained payment SDKs. |
| PAY-02 | Qualify x402 v2 `exact` on one EVM network first, proposed Base/USDC. Qualify MPP Tempo `charge`, then bounded `session` billing. Pin all exact dependencies after the compatibility spike. |
| PAY-03 | The requested business model and payment protocol are independent. The same service may offer both protocols; one purchase selects one payment offer. |
| PAY-04 | Default managed merchant is the Hearth operator. Direct mode pays the vendor's advertised recipient. Separate platform fees are explicit. |
| PAY-05 | Wallet connection, proof of ownership, spending authorization, and workspace access are separate operations. |
| PAY-06 | Browser-held wallets support foreground signatures. Background spending requires a separately qualified delegated signer. Do not equate EVM wallet connection with Tempo access-key support. |

The helper adds a Node runtime to gateway packaging; that is an explicit operational cost. Start with `mppx`, `viem`, the MCP SDK, and the official `@x402/*` packages needed for the qualified flows. Prefer the official compatibility wrapper where the pinned version preserves the required semantics; do not implement cryptography or transport metadata by hand.

## 3. Universal and transformable UI contract

### Shared state and layout

Extract `useHarnessSession` from `ThreadView`: selected thread, received journal, provisional text, draft, attachments, pending tool approvals, pending purchases, connection status and commands. Keep existing hooks and reducers underneath. Moving a panel or switching profiles must not remount the session subscription or clear the draft.

Register these initial layout components: `sidebar`, `conversation`, `composer`, `artifacts`, `changes`, `terminal`, `task-list`, `usage`, and `tool-details`. The layout tree supports rows, columns, tabs, drawers, split sizes and responsive breakpoints. Component props are validated configuration, not HTML or executable expressions.

The Hearth-owned control strip sits outside the customizable tree. It shows the actual runtime/model, workspace, connection state, stop control, outstanding approvals and active spending limit. Detailed approvals open a standard Hearth-owned surface. Profiles may compact this strip but cannot remove it. Layout changes never auto-approve a pending operation.

Example proposed import/export contract:

```json
{
  "schemaVersion": 1,
  "id": "research-desk",
  "name": "Research desk",
  "base": "hearth",
  "layout": {
    "kind": "row",
    "children": [
      { "kind": "slot", "slot": "sidebar", "width": 256 },
      {
        "kind": "column",
        "children": [
          { "kind": "slot", "slot": "conversation", "grow": 1 },
          { "kind": "slot", "slot": "composer" }
        ]
      },
      { "kind": "slot", "slot": "artifacts", "width": 400, "below": "drawer" }
    ]
  },
  "appearance": { "palette": "graphite", "density": "comfortable", "replyWidth": 800 },
  "composer": { "attachments": true, "modelPicker": true, "toolPicker": true },
  "renderers": { "tool": "compact", "code": "editor", "artifact": "panel" }
}
```

Published profiles have immutable revision IDs and a schema version. Resolve routes by profile ID, persist the selected revision as a preference, and export portable configuration without private thread IDs or secrets. Invalid/missing profiles fall back to bundled Hearth. Local drafts are keyed by person/thread, not profile, to avoid disclosure after account switching.

### Transforming from a prompt

Add an Appearance action: **Describe your workspace**. Example: “Make this a minimal ChatGPT-like chat; put tool calls in a drawer and open generated reports on the right.”

The authoring tool returns only a candidate `UiProfile`. Validate it, show a preview using the current authorized projection, and let the person apply/save it. Preview never invokes model/tool/payment commands. Import/export uses the same validation. Restore previous revision is one action. Layout changes apply immediately; provider changes remain explicit existing provider operations.

This is extensible to additional harness interfaces: layout-only changes need a profile; a new visual component needs a registered renderer; a new runtime needs an adapter plus capability conformance. A skin cannot supply missing execution behavior. Unsupported features stay unavailable with a clear explanation.

Initial routes: `/chat` for the selected profile/new-thread flow and `/chat/:id` for a thread; keep `/threads/:id` working. Optional `/chat?ui=chatgpt-style` selects presentation only. Keep operational machine/team/admin pages on their existing routes.

Simple chat uses a default machine only when the person already has access, otherwise it opens the existing machine selector. Wake through the existing lifecycle. A layout never silently creates a machine or bypasses its grant. Optional preset recommendations for model/toolset are presented as choices when creating a new thread; they do not change an active binding.

## 4. Payment products and money flow

| Mode | Seller/recipient | Funding and price | Credential ownership |
| --- | --- | --- | --- |
| Managed retail MCP | Hearth operator, or a deliberately onboarded merchant | Customer accepts a retail quote; merchant pays upstream wholesale cost | Merchant's authorized vendor account stays in the gateway |
| Direct vendor | Actual vendor or vendor gateway | Customer wallet accepts the vendor quote; any Hearth fee is separate | Delegated customer signer or foreground wallet; no shared owner subscription |
| Existing vendor account | Vendor bills its customer normally | No wallet payment for that vendor; Hearth usage is accounted separately | Customer's OAuth/API credential reference in protected gateway storage |

Both managed and direct purchases support either protocol where offered. Service registry entries declare `transport`, endpoint, named tools, schemas, effect class, credentials required, payment offers, merchant identity, accepted assets/networks, price/version, timeout and recovery capabilities.

For managed prices, store `fixed` or `upstream_cost_plus` rules. If using markup basis points, calculate on integer atomic amounts with documented rounding, then freeze the retail amount in the quote. Do not recompute it during payment. Example only: upstream 10,000 units plus 50% markup gives a 15,000-unit retail charge, leaving 5,000 units gross spread before costs. Commercial enablement requires the vendor to permit this use.

The customer accepts the retail price; internal wholesale cost may remain merchant-private. Receipts must identify the actual merchant and distinguish a retail charge from a direct vendor charge. Never present a resale price as the vendor's own price.

For direct mode v1, use zero per-call platform fee plus existing separately recorded Hearth service charges, or a separately accepted fixed platform fee. If a separate fee is enabled, persist both legs and the partial-success policy. Do not imply two transfers across vendors/chains are atomic. MPP split payments are an optional later optimization only when the vendor's actual offer supports them and every recipient is approved.

### Wallet and authorization flow

1. Sign in through existing Hearth identity; choose a machine the person can use.
2. Link an EVM or Tempo wallet through a nonce/domain/expiry-bound proof using the appropriate supported wallet flow. Prove account ownership server-side; invalidate the nonce after use.
3. Create a spend policy for a person/team and task/run scope. Defaults: explicit confirmation for purchases; the person can authorize a bounded task allowance.
4. For foreground x402, present the exact offer and request the compatible wallet signature. If the browser closes before signing, persist `awaiting_signature` and resume later.
5. For background MPP, create a gateway-held session signer and obtain a Tempo authorization with token, contract/function, recipient, amount and expiry restrictions. Verify the published authorization before use. Keep the parent wallet key outside Hearth.
6. For background x402, qualify the exact scheme and delegated signer in Phase 0. If wallet-native scoped delegation is unavailable, the explicit fallback product is a separately funded, gateway-managed agent wallet with a limited balance and no automatic refill. Label operator key custody plainly. Do not ship this fallback until the operating/custody decision and withdrawal/recovery flow are accepted; foreground x402 remains supported meanwhile.
7. Revoke spending in Hearth immediately; submit/observe any corresponding on-chain revocation separately. Already signed payloads or issued vouchers may remain usable until their protocol expiry, so retain reservations and show this limit. A UI logout is not a refund or proof of revocation.

Budgets are per network/asset with exact integer amounts. USD equivalents are labeled estimates with a valuation timestamp. Reserve model/compute costs through their existing accounting; show them alongside tool costs without charging twice. Parent/child agents share the authorized run allowance unless a person explicitly grants another.

## 5. Broker, execution and recovery contracts

### Purchase identity

Normalize each offer into a `PurchaseQuote`: purchase ID, payer/person/team, thread/run/epoch, tool-call ID, execution binding reference, service/tool, canonical request digest, protocol/transport, asset/network, recipient(s), amount/cap, fee components, source challenge reference/digest and expiry. Secret payment payloads are private references, never journal content.

The broker checks the current person/machine grant, effect approval, spend policy and remaining allowance, then reserves atomically before signing. Payment approval does not replace an existing outside-action approval. An explicit combined approval can authorize both when its UI states both; the model cannot create a standing allowance.

Use one private helper contract: `probe`, `prepare`, `execute`, `status`, `revoke`, `close_session`. Rust issues a short-lived signed execution permit bound to the purchase, payer, request/offer digests and amount cap. The helper checks it and uses only the referenced signer. Caller-supplied recipient/amount changes invalidate the permit. Bind the helper to a protected Unix socket and manage its lifecycle/joins; do not expose it publicly.

Allow the helper to access only configured service origins for enabled operations. A challenge that changes origin, recipient, asset, amount or selected protocol requires revalidation; it cannot trigger an uncontrolled automatic fallback or second payment. TLS/service-origin checks and bounded redirects belong in the ordinary vendor transport. A catalog recommendation is not spend authorization.

### Two outcome tracks

Payment: `quoted -> awaiting_authorization -> reserved -> signing -> authorized -> settlement_pending -> settled`, with `rejected`, `expired`, and `uncertain` where applicable.

Tool fulfillment: `not_started -> running -> succeeded | failed | uncertain`.

These are independent. Some protocols finalize payment after serving the resource. The driver must record observed transitions according to the actual protocol instead of imposing a universal pay-then-execute sequence. A valid signature is not settlement; a receipt requires verification according to the protocol; a paid request can still fail to produce a result.

Before each external effect, persist durable intent. Store the upstream request identity and supported idempotency key. If the process dies after submission, keep the reservation and reconcile with vendor/facilitator/chain evidence. Do not automatically purchase again when the vendor offers no reliable status/result-recovery seam. Provide an operator review state for unresolved cases.

All payment-producing tools are `outside` effects and `Replay::Never`, including paid reads. An SDK retry is allowed only within the same approved purchase and supported replay semantics; it may not create another authorization silently. Persist successful authorized result references for retries/reconnect. Retrieval requires the same Hearth permissions and any applicable vendor access terms.

### Protocol-specific requirements

- **x402:** handle HTTP challenge/credential/receipt fields through the official SDK; separately qualify the official paid-MCP path. Start with v2 `exact`, one asset/network and configured facilitator. Use the Payment Identifier extension only when the seller actually supports it. Header presence alone does not establish execution idempotency.
- **MPP HTTP:** use `WWW-Authenticate: Payment`, the SDK's supported credential transport and payment receipt validation. Do not overwrite Hearth bearer authentication while forwarding a vendor credential.
- **MPP MCP:** preserve payment errors and JSON-RPC `_meta` through the official transport. HTTP-200 JSON-RPC payment-required responses must still enter the broker. Do not treat them as successful tool results.
- **MPP sessions:** persist channel identity, deposit/top-up state, cumulative authorized/settled amounts, voucher progress, refunds/withdrawals and close status. Reserve deposit exposure and incremental spending without counting deposits and consumed balance twice. A top-up requires remaining allowance. Cancellation stops new vouchers; channel closure/refund is separately observed.

Initial HTTP direct tools: `services.search`, `services.describe`, `services.quote`, `services.execute`, `services.purchase_status`. Catalog discovery and quote requests must themselves be identified as free or paid. MCP tool exposure uses the same broker and call IDs; do not maintain a second payment engine for MCP.

Native providers receive access only to a scoped Hearth MCP facade/bridge, never payment keys. Qualify built-in execution first. Qualify Codex and Claude separately after their existing readiness prerequisites; until then their paid-tool capability remains unavailable. A ChatGPT-style profile can use the built-in runtime immediately after its own gate.

## 6. Persistence and APIs

Create modules before declaring them. Allocate migration numbers only immediately before implementation: versions through 0053 are present in the inspected tree, including concurrent work. Register new migrations in `src/db.rs` and verify fresh and upgrade paths. Do not renumber another session's migration.

| Proposed storage | Purpose and key rules |
| --- | --- |
| `ui_profiles`, `ui_profile_revisions`, `ui_preferences` | Person/team ownership, immutable published configuration, selection; no financial authority |
| `wallet_links`, `spend_policies`, `signer_authorizations` | Proven account link, explicit scope and revision, expiry/revocation, protected signer reference; no raw private keys |
| `service_offerings`, `service_price_versions` | Operator-enabled tools and immutable quoted commercial terms |
| `purchases`, `purchase_events`, `purchase_attempts` | Stable request identity, two outcome tracks, external submission evidence, append-only transitions |
| `commerce_entries`, `payment_sessions` | Balanced asset-specific reservations, charges, releases, merchant liabilities/refunds, channel state; unique external receipt/settlement application |

Use append-only commerce entries plus transactional constraints; totals derive from recorded entries. Keep wholesale expense, retail revenue, customer debit, fee and vendor-direct amounts separate. Direct vendor payments are tracked spend, not Hearth revenue. A managed paid failure creates a documented refund/retry entitlement, not silent success. Refunding a wallet transfer is a separately recorded transfer.

Proposed endpoints, all under existing identity/Origin/CSRF controls and authorized per resource:

| Endpoint | Purpose |
| --- | --- |
| `GET /api/v1/ui-profiles` | Authorized bundled/saved profiles and revisions |
| `POST /api/v1/ui-profiles` | Validate and save a profile candidate |
| `PUT /api/v1/me/ui-preferences` | Select profile revision/layout preferences |
| `POST /api/v1/wallets/challenges`, `POST /api/v1/wallets/links` | Initiate and verify wallet ownership |
| `GET /api/v1/wallets`, `POST /api/v1/spend-policies` | Funding capability/status and explicit task allowance |
| `POST /api/v1/spend-policies/{id}/revoke` | Stop new spending and report residual authorizations |
| `GET /api/v1/services` | Filtered catalog with real supported payment capabilities |
| `POST /api/v1/threads/{id}/purchases/quote` | Quote exact request, recipient and total |
| `POST /api/v1/purchases/{id}/authorize` | Consent to immutable quote/scope |
| `POST /api/v1/purchases/{id}/signature` | Submit foreground signature bound to the purchase |
| `GET /api/v1/purchases/{id}` | Current payment and fulfillment states |
| `GET /api/v1/threads/{id}/purchases` | Itemized receipts and unresolved purchases |
| `/mcp` | Separate qualified external MCP transport using the same retail offerings and broker |

In the first release, external MCP buyers also need a Hearth account and a supported scoped MCP authentication flow. Reuse existing identity/session mechanisms where applicable and qualify the external MCP client's OAuth/token flow in P0; do not assume browser cookies alone are a complete remote-MCP login. Authentication identifies the person; x402/MPP establishes the payment. Paid discovery does not grant machine access. Anonymous wallet-only purchasing is a separate later product decision.

Add journal references `purchase.quoted`, `purchase.authorization_required`, `purchase.updated`, `purchase.receipt`, `spend_policy.revoked`, and `payment_session.updated`. SSE/AHP references project commerce truth; UI profile changes stay presentation preferences. Receipt detail is fetched through authorized endpoints, with payer-private fields hidden from other thread viewers.

## 7. Ordered implementation backlog

Execution evidence is tracked in `docs/verification/universal-harness-payments/implementation.md`. The roadmap below retains its acceptance criteria; source existence alone does not complete a task. Ownership below names implementation responsibility. Execute sequentially against an isolated candidate when reconciling the current shared work. Reuse existing behavior; do not rewrite unrelated provider/host code.

| Task | Owner | Concrete deliverable and files | Depends on | Acceptance gate |
| --- | --- | --- | --- | --- |
| P0.1 Freeze scope and compatibility | Architecture/payments | Add `docs/verification/universal-harness-payments/compatibility.md`; record candidate identity, selected test vendors/assets, SDK versions, signer capability matrix and readiness dependencies | None | Each protocol has a pinned, reproducible test recipe; every unqualified capability is labeled |
| P0.2 Prove payment SDK seams | Payments | Add private `adapters/payments/` spike with `package.json`, lockfile and `tests/compatibility.test.ts`; use official SDKs with local mock merchants | P0.1 | x402 HTTP + MCP, MPP HTTP + MCP, and MPP session persistence are exercised; interception before every signature works |
| P1.1 Extract chat controller | UI | Create `web/console/src/harness/useHarnessSession.ts`, `components/Conversation.tsx`, `Composer.tsx`, `ToolTimeline.tsx`; adapt `pages/ThreadView.tsx` using existing hooks | P0.1 | Existing thread/approval/compare/draft/reconnect tests pass without changed behavior |
| P1.2 Define layout contract | UI | Create `web/console/src/harness/profile.ts`, `layout.tsx`, `registry.ts`, `ControlStrip.tsx`, bundled `profiles/*.json`; publish `docs/contracts/ui-profile-v1.md` and shared valid/invalid fixtures | P1.1 | Same recorded/live thread renders in four profiles; approvals/stop remain available; no duplicate subscription |
| P1.3 Persist and author profiles | UI/control | Add `crates/hearth-control/src/ui_profiles/{mod.rs,http.rs}`, profile migration, `harness/ProfileEditor.tsx`, `pages/Chat.tsx`; extend `routes.tsx`, `api.ts`, `queries.ts` | P1.2 | Prompt -> validated preview -> apply -> export/import -> restore works; preview has zero execution side effects |
| P2.1 Add commerce domain | Control | Create `crates/hearth-control/src/commerce/{mod.rs,types.rs,policy.rs,ledger.rs}`, migrations, authorization actions, registration in `db.rs`/`lib.rs` | P0.2 | Quote/policy/ledger tests prove exact amounts, transactional shared budget reservations, permission denial and immutable price snapshots |
| P2.2 Add wallet authorization | Control/payments | Create `commerce/wallets.rs`, `commerce/signers.rs`, `adapters/payments/src/signers/{evm.ts,tempo.ts}`, `web/console/src/payments/WalletConnect.tsx`, `SpendPolicyDialog.tsx` | P2.1 | Ownership proofs cannot be reused; connection alone cannot spend; expiry and revocation deny new authorizations |
| P2.3 Complete private helper | Payments | Add `adapters/payments/src/{server.ts,contracts.ts,x402.ts,mpp.ts,sessions.ts}`, Rust `commerce/driver.rs`, protected socket config and packaging | P2.2 | Helper cannot change approved request/recipient/cap; helper restart restores pending state; no signer material reaches logs/guest/UI storage |
| P3.1 Govern remote tool execution | Control | Add `crates/hearth-control/src/integrations/{mod.rs,catalog.rs,mcp.rs,http.rs}`, `commerce/broker.rs`, `threads/purchases.rs`; modify tool spec/admission/recovery seams and `http.rs` | P2.3 | Built-in agent discovers, quotes, requests approval and consumes one paid result; paid reads are not replayed after interruption |
| P3.2 Present purchases | UI | Add `payments/{PurchaseCard.tsx,Receipt.tsx,SpendMeter.tsx}`, extend journal projections and usage page; add control-strip wallet/budget actions | P3.1, P1.3 | All profiles show identical recipient, total, allowance, payment state and tool outcome; reconnect restores pending signature/approval |
| P4.1 Ship direct vendor mode | Control/payments | Implement `commerce/direct.rs` and two configured fixtures: x402 vendor and MPP vendor; then one approved real vendor per protocol | P3.2 | Vendor receives payment directly; result is linked to its receipt; Hearth revenue excludes vendor-direct amounts |
| P4.2 Ship background/session spending | Payments | Complete `commerce/reconcile.rs`, durable channel store, status/close flows and qualified signer mode | P4.1 | MPP continues within allowance after browser close, stops on cap/revocation, and survives helper/control restart; x402 background support matches the proven signer matrix |
| P5.1 Add retail offerings | Control | Create `commerce/retail.rs`, `commerce/pricing.rs`, `integrations/merchant.rs`, configuration/management API and vendor credential references | P4.1 | Quote freezes retail price; customer charge, wholesale expense, margin and fulfillment/refund liability reconcile |
| P5.2 Expose paid MCP | Payments/control | Add `adapters/payments/src/merchant.ts` for protocol transport, Rust `commerce/merchant.rs` for identity/admission/fulfillment; serve `/mcp` through trusted ingress | P5.1 | External x402 and MPP clients buy one configured tool at the same published retail terms; free discovery remains usable; unpaid calls do not reach upstream |
| P5.3 Add account invoices/receivables | Control | Extend `billing.rs`, `docs/operations/billing.md`, `web/console/src/pages/UsagePage.tsx` and CLI statement output | P5.1 | Account mode records retail receivables without pretending collection occurred; card collection remains disabled until separately implemented |
| P6.1 Qualify additional harnesses | Runtime | Extend existing operator-owned provider/ACP configuration, native bridge and tests rather than dynamically adding executables from profiles | P3.1 and existing provider readiness gates | Built-in, Codex and Claude independently pass the same purchase/approval/cancel contract; unsupported combinations stay disabled |
| P6.2 Package and release | Release | Add `docs/operations/agent-payments.md`, feature switches, deployment configuration, `scripts/smoke-agent-payments.sh`, E2E suites and rollback runbook | All required earlier gates | Fresh/upgrade DBs, installed helper lifecycle, full selected-capability journey, reconciliation and rollback checks pass on the declared candidate |

P1 can produce a UI-only preview while payment qualification proceeds. Paid previews require P0–P4; retail release also requires P5. Background x402 cannot be advertised as complete until its delegated/funded signer is approved and qualified. It does not block foreground x402 or background MPP.

Treat P0 as a bounded feasibility milestone: if a required SDK hook, MCP authentication flow or signer is unavailable, record the exact failed fixture and choose the smallest supported alternative before implementing the dependent phase. Do not compensate with a custom cryptographic protocol or an unbounded hot wallet.

### Required first acceptance journey

Sign in -> open a built-in thread in ChatGPT-style -> link Tempo -> approve a small test allowance -> invoke an MPP paid-data tool -> switch to workbench while running -> close/reopen browser -> receive a real result and receipt -> revoke allowance -> observe the next paid call denied. Repeat the direct purchase using foreground x402 on its qualified network. Finally buy the same class of tool through a marked-up Hearth MCP offer, proving the merchant receives the retail charge and the upstream vendor cost is recorded separately.

## 8. Verification and failure cases

Create public-seam suites rather than tests of internal method calls:

| Proposed test target | Observable behavior |
| --- | --- |
| `web/console/tests/harness-profiles.test.tsx` | Four profiles preserve the same thread, draft, pending approvals and stop behavior; invalid profile falls back |
| `web/console/tests/profile-authoring.test.tsx` | Preview/import cannot execute actions; saved custom layout round-trips and restores |
| `web/console/e2e/harness-payments.spec.ts` | Real served app, phone/desktop, keyboard/axe, profile switch during streaming, reconnect, quote and receipt detail |
| `crates/hearth-control/tests/commerce_policy.rs` | Wrong payer/machine, stale quote, changed recipient, expired authority and insufficient shared allowance deny before signing |
| `crates/hearth-control/tests/commerce_recovery.rs` | Crash after submission stays uncertain, reserves exposure, and does not create another purchase; supported status reconciliation resolves it |
| `crates/hearth-control/tests/commerce_ledger.rs` | Retail charge/wholesale expense/direct spend/fee/refund are distinct, asset-correct and applied once |
| `crates/hearth-control/tests/paid_mcp.rs` | Built-in and qualified provider bridge routes use the same authority; unauthorized or unpaid external call cannot invoke vendor |
| `adapters/payments/tests/protocols.test.ts` | HTTP and JSON-RPC challenges handled correctly; malformed/expired receipts rejected; one selected rail per purchase |
| `adapters/payments/tests/sessions.test.ts` | Voucher/deposit accounting, cap/top-up denial, restart, cancel/close/refund, and receipt deduplication |

For every new money/authority guard, remove it and prove the public test fails, restore it and record a replayable mutation. Tests own and join helper/server work. Assert nonzero selected test counts. Deterministic mock merchants are test seams; shipped pages use real authorized backend data.

Run checks in the project's designated build/test environment after coordinating it with the current owner. Existing `scripts/lima-dev.sh` syncs and replaces its VM copy, so do not run it against a shared active VM without coordination; never target the live `hearth` VM for verification. Commands from a dedicated candidate/test environment:

```bash
npm --prefix web/console run typecheck
npm --prefix web/console test -- tests/harness-profiles.test.tsx tests/profile-authoring.test.tsx
npm --prefix web/console run build
npm --prefix web/console run e2e -- e2e/harness-payments.spec.ts
npm --prefix adapters/payments run typecheck
npm --prefix adapters/payments test
cargo test -p hearth-control --test commerce_policy --test commerce_recovery --test commerce_ledger --test paid_mcp
bash scripts/regression-mutation-check.sh
bash scripts/smoke-agent-payments.sh
```

`adapters/payments` scripts and new test/smoke targets above must be created by their tasks; they do not exist at plan time. Run existing affected console/control/provider tests as well, once after integration. Before each scoped commit use `bash scripts/check-before-commit.sh <explicit-owned-files>`; before pushing use the actual installed pre-push dispatcher/checks. Never skip hooks. Report every executed hook as passed/failed/skipped.

Networked tests default to mock vendors/test networks and cannot spend production funds. A real vendor/payment smoke requires a named merchant, asset/network and explicit test cap from the operator. Source inspection and a fake receipt do not establish successful payment.

## 9. Release, rollback and concrete risks

Feature switches: `ui_profiles`, `payments_enabled`, `direct_vendor_payments`, `retail_mcp`, `background_spend`, and an explicit allowed network/asset list. Keep payment features off by default on upgrades and enable them by qualified capability, not UI profile.

| Concrete failure | Likelihood/basis | Response and complexity boundary |
| --- | --- | --- |
| A request succeeds remotely but its response is lost | Ordinary network/process failure; money is an external effect | Durable purchase ID, reservation and reconciliation are required core work. No distributed exactly-once claim. |
| Parallel child agents overspend a task allowance | Expected when several tools/subagents run together | Transactional reservation of the shared per-asset budget. No separate distributed budget service. |
| A payment SDK signs automatically after an unexpected replacement challenge | SDK wrappers intentionally retry payment flows | Permit validation at signing and fixed purchase scope. Do not add broad auto-fallback between rails. |
| A profile hides a pending financial decision or drops a draft | Layout changes during active work are explicitly required | Shared controller plus fixed control strip. No arbitrary UI plugin sandbox in v1. |
| A wallet cannot delegate on the selected x402 rail | Wallet/scheme capabilities differ | Foreground signatures remain available; background capability stays disabled until qualified. No pretend universal delegation. |
| Current native/gateway composition is not production-qualified | Recorded in existing readiness checklist | Keep provider/payment combinations gated; pay-enabled UI does not clear runtime readiness. |

Rollback: disable new purchases and revoke local spend authority; keep status reconciliation, receipts and channel closure running. Switch people back to bundled Hearth profile. Preserve commerce tables, signed obligations, receivables and audit data. Do not down-migrate away payment evidence or assume disabling the UI cancels issued signatures.

For self-hosting, all non-payment UI and existing workspace features remain usable without payment services. Package the helper as an optional gateway component with pinned dependencies, startup/health diagnostics, restrictive socket access and no dependence on a managed wallet vendor for the basic self-hosted path.

## 10. Immediate queue and plan control

1. Reconcile the intended Hearth candidate and current readiness ownership without disturbing concurrent work.
2. Complete P0.1's exact protocol/network/asset/signer matrix. Resolve background x402 custody/delegation before promising unattended support.
3. Build P0.2's local protocol spike and P1.1's existing-chat extraction as separately reviewable increments after implementation is requested.
4. Deliver four profiles on the same real thread, then add profile authoring/persistence.
5. Add the commerce core and one direct vendor per protocol before retail pricing and the external paid-MCP endpoint.

Update this plan when SDK behavior, wallet support, readiness evidence or user scope changes. Record which task changes and its acceptance impact. Do not mark a phase complete from source existence or a previous candidate's test count.

Planning assumptions still to resolve in P0: first real vendor and permitted resale agreement; exact accepted Tempo token and fee asset; supported EVM wallet connectors; production facilitator; production signer storage/key custody; actual readiness candidate. These do not block the UI contract or deterministic payment spike, but do block their corresponding real-money release claims.

## 11. Primary references and decisions they inform

- [Nanocode TypeScript source](https://github.com/gakonst/nanocode-ts), especially `src/machines/{wallet,account,payment,mcp}.ts`: delegated wallet onboarding and payment-aware tool patterns. Exact dependency versions must be re-pinned in P0.
- [Nanocode Cloudflare application](https://github.com/gakonst/nanocode-cloudflare-durable/blob/main/worker/index.ts): concrete separation of site model gateway and visitor-funded paid tools; custom ChatGPT-style presentation.
- [x402 MCP guide](https://docs.x402.org/guides/mcp-server-with-x402): official paid API/MCP integration and payment-policy checks. This is the basis for qualified MCP support, not a reason to auto-approve SDK defaults.
- [x402 Payment Identifier](https://docs.x402.org/extensions/payment-identifier): optional supported idempotency mechanism; seller support must be verified.
- [MPP and x402 compatibility](https://mpp.dev/guides/use-mpp-with-x402.md): separate protocol encodings and official compatibility adapters; extension-preserving behavior must be retained.
- [MPP MCP transport](https://mpp.dev/protocol/transports/mcp.md): JSON-RPC payment errors, credentials and receipts; an HTTP-only wrapper is insufficient.
- [MPP agent spending](https://mpp.dev/guides/managing-agent-spend.md): Tempo access-key constraints and runtime-specific spending authority.
- [MPP split payments](https://mpp.dev/guides/split-payments.md): optional merchant-offered split charges; no assumed universal cross-vendor split.

Verification of this document: planning/source inspection only. No runtime implementation, tests, migration, wallet connection, financial transaction, deployment or production enablement is claimed.

## Implementation change note: v1.0 -> v1.1

The owner requested implementation on 2026-10-24: “Start implementing the plan in hearth, beginning with the protocol compatibility checks and the universal chat UI, then continue through wallet payments and marked-up MCP access.”

The deterministic SDK boundary and live payment qualification are tracked separately. Implementation may proceed using local merchants and offline/mock signers behind disabled financial-execution paths; enabling real purchases still requires the supported wallet/signer, durable broker composition, vendor and protocol qualification. This does not treat channel serialization as a paid-session pass or a parsed receipt as verified settlement.

Candidate: `/private/tmp/hearth-universal-implementation`, branch `codex/universal-harness-payments`, based on `9663445`. Existing shared-checkout changes are preserved separately until integration.

## Implementation continuation: broker, foreground signing and paid MCP

The continuation composes the fixed one-command SDK helper over owned stdin/stdout with Rust authority, replacing the proposed private socket server. It adds the configured catalog, durable broker, foreground EOA wallet handoff, receipt/recovery UI, direct vendor purchases and authenticated direct/retail MCP serving for x402 EIP-3009 and MPP Tempo push charge. Both outcome tracks retain independent settlement evidence; paid unclaimed fulfillment resumes without another payment, while claimed vendor calls never replay.

This closes the local foreground composition work, not the full release roadmap. Paid sessions, delegated spending, additional harness qualification, refunds/invoices and live vendor/facilitator/wallet release checks remain open. Current evidence is [continuation.md](../verification/universal-harness-payments/continuation.md).

## Integration and embedded-wallet continuation

The owner requested integration into Hearth and live qualification, then requested “privy or something less expensive just like privy” and supplied a public Privy App ID. The first optional adapter uses Privy’s free developer tier, with a shared EIP-1193 boundary so wallet providers do not define commerce authority. Openfort is a pricing alternative, not an implemented or qualified adapter. No paid vendor plan or general spending authority follows from that choice.

Live unpaid probes selected Elfa x402 and AIsa MPP; AIsa requires persistent per-purchase HTTP request identity. The qualification tool cannot sign or pay. Provider SDK setup needs the explicit console-only CSP and public browser App ID; wallet prompts, chain settlement and vendor delivery remain separate acceptance cells. Combined-source integration preserves fleet migrations 52–53 before payment migrations 54–57. Operator procedure: [payment qualification](../operations/payment-qualification.md).
