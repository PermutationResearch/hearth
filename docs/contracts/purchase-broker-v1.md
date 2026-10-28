# Purchase broker v1 implementation contract

Baseline: `4c29a46`. This continuation implements foreground, per-purchase consent. No background signer or funded wallet is installed. Real transfers are outside test execution.

## Authority and configuration

Rust owns authentication, thread/starter permission, linked wallet, immutable prepared quotes, approval, atomic exposure and idempotent submission/fulfillment claims. The fixed operator-configured Node helper reads one JSON command on stdin and writes one JSON response. It has no signing key. Each command is reconstructible from durable prepared material; process memory is not the authority. Request cancellation must stop and join its child; an interrupted submitted purchase retains exposure.

Optional `[payments]` has absolute `program`, fixed `args`, and `services`. Each service has `id`, `name`, `mode` (`direct`/`retail`), `protocol` (`x402`/`mpp`), `network`, `asset`, `recipient`, atomic-string `max_amount`, fixed `url`, `transport` (`http`/`mcp`), optional `method` (default POST), optional HTTP-only `request_id_header` (only `X-Request-ID`; persisted purchase UUID, never a static credential override), optional `tool_name`, optional `resource_url` (bounded absolute logical URI such as `mcp://vendor/tool`, compared exactly and never fetched), optional `headers_env` (environment variable holding a JSON header map), and `rpc_url`. Retail adds `wholesale_amount`, `markup_basis_points`, optional `facilitator_url` (required for x402), and `challenge_secret_env` (required for MPP). Retail `url` is the operator's upstream data endpoint; its fixed credentials never reach browser/MCP responses. Catalog and URLs come from configuration, never arbitrary agent-supplied URLs. HTTPS required except explicit loopback test fixtures. No config means unavailable.

Retail charges the customer the frozen cost-plus amount and records the configured wholesale expense separately when fulfillment occurs. This is an expense/receivable accounting record, not proof of a separate vendor transfer. A direct purchase pays the configured vendor recipient; no Hearth markup is added. MPP is charge/push only; paid sessions remain excluded.

## Browser API (snake_case outer fields)

All routes use existing account authentication and CSRF. Authorization is rechecked for reads, approval and submission.

- `GET /api/v1/payment-services` -> `{available,services:[{id,name,mode,protocol,network,asset,recipient,max_amount}]}`.
- `GET /api/v1/threads/{thread}/purchases` -> `{purchases: PurchaseView[]}`.
- `POST /api/v1/threads/{thread}/purchases` body `{id:UUID,service_id,wallet_id:UUID,arguments:object}` -> PurchaseView. Caller supplies a stable idempotency UUID; same identity/arguments returns the existing purchase and never probes/signs/pays again.
- `GET /api/v1/purchases/{id}` -> PurchaseView for status polling.
- `POST /api/v1/purchases/{id}/approve` -> PurchaseView including `signing`. Exact immutable quote consent; create and reserve a one-purchase allowance. Repeated calls return the same signing instruction and never create another reservation. For a broadcasting wallet action, mark submission durably before returning the instruction.
- `POST /api/v1/purchases/{id}/submit` body `{proof:unknown}` -> PurchaseView. x402 proof is `{signature:hex}`; MPP push proof is `{transaction_hash:hex}`. Recheck person/thread/wallet/expiry, atomically admit one submission, verify the proof against stored terms, and perform the paid operation once. Retries read durable state; paid requests and claimed fulfillment are never replayed. A receipted retail purchase may resume only settlement-committed, unclaimed fulfillment without another payment or wallet action.
- `POST /api/v1/purchases/{id}/cancel` cancels unsubmitted quoted/approved work or records an uncertain outcome for an armed broadcasting action. It must not release possibly spent exposure.

PurchaseView: `{id,thread_id,service_id,service_name,mode,protocol,wallet_id,wallet_address,chain_id,state,quote,retail,signing,result,receipt,error}`. State: `preparing|quoted|approved|submitted|uncertain|completed|failed|cancelled`. Quote is null while a durable prepare claim is incomplete, otherwise uses the existing camelCase PurchaseQuote. Retail is null or `{wholesale_amount,retail_amount,margin_amount}`. Signing is null until approval or `{method,params,broadcasts:boolean}` using `eth_signTypedData_v4` or single-call `eth_sendTransaction`. A repeated approve on an already armed broadcast returns no signing instruction. Network fees are wallet-paid and excluded from the quoted token amount. Browser checks current account and chain against the view immediately before invoking the method and sends only the returned proof. A linked wallet alone cannot approve or spend. Purchase controls sit outside transformable profile layouts.

## Helper JSON (snake_case outer fields)

`prepare`: `{op:"prepare",purchase_id,service,wallet_address,arguments,resource}` -> `{quote,prepared,signing,payment_required,retail}`. `prepared` is private JSON containing exact request/challenge and unsigned wallet material; it must be stored durably and kept out of public views. `resource` is the exact merchant resource URL for the purchase. The helper freezes request, offer, recipient, amount, expiry and wallet. Existing PurchaseQuote digests remain camelCase.

`execute`: `{op:"execute",purchase_id,service,wallet_address,prepared,proof}` -> `{receipt,settlement:{reference,amount},result,fulfillment}`. `fulfillment` is `succeeded|failed|uncertain|not_started`. The helper validates wallet proof against the stored template before external payment effects. Direct executes the one paid vendor request and independently verifies settlement with the configured chain RPC; a vendor receipt alone is not sufficient. Retail verifies/settles the customer payment using the official protocol and returns `not_started`; Rust records unique settlement evidence before upstream fulfillment.

`fulfill`: `{op:"fulfill",purchase_id,service,prepared}` -> `{result,fulfillment}`. Retail only: invoke the fixed upstream endpoint using operator credentials after Rust has committed settlement and claimed fulfillment. Never perform upstream access on an unpaid challenge.

`challenge`: use the stored `payment_required` from prepare; Rust need not create another payment offer. `proof` may also be `{payment:PaymentPayload}` or `{credential:object|string}` for external MCP clients; helper must bind it to the same stored terms and linked wallet before effects. Do not accept caller-selected settlement evidence.

An external x402 SDK payer generates its own EIP-3009 nonce/time fields. Its payment must match the stored accepted offer, resource, linked payer, recipient and atomic amount, satisfy the bounded authorization window, and arrive before stored quote expiry. Browser `{signature}` instead matches the exact prepared typed data. Both paths require official verification and independently checked chain settlement; a facilitator success JSON alone is not sufficient.

Output is one `{ok:true,value:...}` or `{ok:false,error:string}` line. Helper input is bounded to 1 MiB, output to 2 MiB, and overall execution to 55 seconds; Rust owns a 60-second deadline and cancellation/join. Do not echo credentials or signatures in errors/logs. RPC/facilitator failures after submission leave durable uncertainty rather than pretending no money moved. Digests of durable JSON use a canonical sorted-object representation across languages.

Direct settlement, receipt, known fulfillment outcome and result commit together. A verified payment followed by a vendor connection/body failure retains its receipt with uncertain fulfillment. MCP reports `hearth/payment_state: settled` independently from `hearth/purchase_state: uncertain`. Only the public MPP transaction hash is cached by the browser for same-purchase recovery; authorization signatures are not persisted.

An already armed MPP wallet action can finish after quote expiry or wallet unlink. Its original immutable payer identity remains usable for accounting that transfer; unlink still denies new spending. Its proof may still verify/account the existing transfer without granting any new spending. If its direct-vendor challenge has expired, record the proven settlement with failed fulfillment instead of issuing a new challenge or another paid request.

## Public paid MCP

`POST /mcp/{thread}` is authenticated stateless MCP over HTTP using existing account bearer/cookie rules. Support initialize, notifications/initialized, tools/list, tools/call and protocol errors; verify with the official MCP client. Discovery is uncharged. Tool input is `{purchase_id:UUID,wallet_id:UUID,arguments:object}`; clients retain the UUID across the payment retry. Tool names are configured service IDs, covering both direct and retail services with clear recipient/pricing descriptions.

Approval and submission are separate journaled steps. Unpaid tools/call creates/reads the exact purchase. While it is quoted, the call returns an `isError` result with `hearth/purchase_state: quoted` and no payment challenge: the person approves the terms in Hearth (`POST /api/v1/purchases/{id}/approve`), which reserves the one-purchase allowance. Only after that decision does the call return the official x402 or MPP challenge, so no client pays before it. Paid retry supplies `x402/payment` or `org.paymentauth/credential` metadata; that proof is evidence for the submission, never the approval, and a proof for an unapproved purchase is refused with nothing reserved or paid. Rust checks the approval and claims submission once, helper verifies/settles, Rust commits unique evidence, then claims and invokes upstream once. Return official payment receipt metadata and the same durable result on retry. Another account/thread or changed arguments cannot reuse the purchase. The same broker serves browser retail purchases and external paid MCP calls.

## Acceptance

Test through public API/UI/MCP seams with real offline x402 wallet signatures, local merchants/facilitator/RPC fixtures, official MPP credential/transfer validation and the official MCP client. Prove the guards red before fixing. Cover authorization and CSRF, changed terms/signature/account/chain, expiry, replay/concurrency, restart/resume, uncertain outcomes, unpaid upstream exclusion and settled-but-failed fulfillment. Real extension prompts, live vendor funds and chain settlement must be labeled separately from fixtures.
