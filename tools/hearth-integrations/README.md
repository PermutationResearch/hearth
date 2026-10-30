# Hearth integration factory

A local, deterministic browser-integration factory. The coding agent you already use is the minter, through stdio MCP. A host-side Guardian validates declarative actions before dispatch, compiles an inspectable versioned artifact, and requires explicit local operator approval of its exact SHA. Approved tools run without a model, provider key or generated-code evaluation.

This first slice supports operator-reviewed **public read-only pages**: navigation/query parameters, bounded fill/click steps for GET forms, and bounded text extraction through exact role/name or testId selectors. It supports HTTP(S) at exact approved origins and GET/HEAD only. All redirects, WebSockets, downloads, authentication/login/2FA, write workflows, arbitrary JS/CSS/evaluate, HTTP API reverse engineering, automatic retries/healing and auto-approval are outside this slice.

The Guardian is deterministic policy plus a review gate. GET can still have site-specific effects; a browser route guard does not prove all effects of a site or create a general browser sandbox. Review the site and plan. The CLI/filesystem authority is the actual approval boundary; a process with equivalent OS access can invoke the CLI or forge a local receipt. Mint MCP tools do not expose that authority. No shared browser profile, persistent cookies, credentials or secret store is created by the factory.

## Use

Requires Node 22+ and pinned Playwright 1.63.0. Install dependencies with the repository's normal dependency process when authorized. The factory does not install dependencies or browsers at runtime. To use an existing browser, set `HEARTH_BROWSER_EXECUTABLE=/absolute/path/to/chrome`. Tests need only loopback fixtures; no external sites or inference services.

From this package directory:

```sh
node bin/hearth-integrations.mjs mint --root /absolute/integrations --origins '["https://public.example"]'
node bin/hearth-integrations.mjs check --plan examples/search.plan.json
node bin/hearth-integrations.mjs draft --root /absolute/integrations --plan /absolute/reviewed.plan.json --minter 'existing coding agent'
node bin/hearth-integrations.mjs inspect --artifact /absolute/integrations/public_search/CANDIDATE_SHA
node bin/hearth-integrations.mjs approve --artifact /absolute/integrations/public_search/CANDIDATE_SHA --sha CANDIDATE_SHA --operator 'operator name'
node bin/hearth-integrations.mjs run --artifact /absolute/integrations/public_search/CANDIDATE_SHA --input '{"query":"example"}'
node bin/hearth-integrations.mjs call --artifact /absolute/integrations/public_search/CANDIDATE_SHA --input '{"query":"example"}'
node bin/hearth-integrations.mjs serve --artifact /absolute/integrations/public_search/CANDIDATE_SHA
node bin/hearth-integrations.mjs inspect --artifact /absolute/integrations/public_search/CANDIDATE_SHA --client true
```

`public.example` and selectors are illustrative, not a tested external integration. Start with browser_open/snapshot in the mint MCP harness; use actual inspected selectors and reviewed origins. Client examples: [examples/clients.md](examples/clients.md).

Mint tools are browser_open, browser_snapshot, browser_fill, browser_click, browser_close, draft_check and draft_write. Neither draft command nor mint tools approve. Initialization/listing needs no browser or model credential. Runtime failures produce structured `{error:{code,message,details}}` diagnostics, including action index and `possiblyDispatched` where appropriate. Cancellation does not roll back actions or imply no request was dispatched. There is no retry or selector repair; Playwright's bounded locator auto-wait remains.

## Choice card (prototype)

`node bin/hearth-integrations.mjs ask` serves two tools. `ask_choice` asks a question with 2 to 6 options, and an optional `recommended` option. If the client declared `elicitation` when it connected, the server sends `elicitation/create` while the call is open, and the client shows the card. Unless `allow_other` is false, the card adds a last choice, "Something else (type it)", which opens a second card with one required text field. Each card has exactly one required field: Codex 0.163.0 would not submit a form while an optional text field was empty. Clients on 2025-11-25 get titled `oneOf` choices; older ones get `enum` + `enumNames`. The recommendation appears only in its label. It is never set as the default.

The result is `{status, choice, answer, question, options, instruction}`. `status` is `chosen`, `answered` (typed text), `declined`, `cancelled`, `timed_out` (15 minutes) or `ask_in_chat`. `ask_in_chat` means the client has no card support or refused this card, and `instruction` tells the agent to ask in plain text. A choice that was not offered is refused. Cancelling the tool call withdraws the open card. Headless clients answer without showing anything (on 2026-10-29, `codex exec` 0.163.0 sent `decline` and `claude -p` 2.1.220 sent `cancel`), so `declined` and `cancelled` do not prove a person decided. A pick is a preference: it does not approve spending, signing or any other action.

Every `tools/call` accepts the protocol's `_meta` field, which Claude Code and Codex send on each call.

## Payment approval (prototype)

The `ask` server also serves `request_payment_approval`: amount (decimal string), asset, network, recipient, optional recipient_label, memo and `expires_in_seconds` (60 to 3600, default 900). Hearth opens a page on `127.0.0.1` showing those exact details with Approve and Reject. The model gets only `{status, approval_id, expires_at, instruction}`; the link and its one-time token never pass through it. `status` is `approved`, `rejected`, `declined`, `cancelled`, `expired` or `unavailable`.

The page reaches the person in one of two ways. A client connected on protocol 2025-11-25 or later that advertises `elicitation.url` gets a URL card and opens the page itself; Hearth then sends `notifications/elicitation/complete`. Every other client gets the page opened in the default browser by the server (`open` on macOS, `xdg-open` elsewhere, or `HEARTH_APPROVAL_OPENER`). On 2026-10-29 that covered both clients: Claude Code 2.1.220 has form cards only, and Codex 0.163.0 advertises URL cards on 2025-06-18 but declines each one without showing it.

The page only answers requests with Host `127.0.0.1:<port>` and the request's token, refuses a cross-site `Origin` on the form post, and takes one decision. It sends `Referrer-Policy: same-origin`: under `no-referrer` Chrome posts the form with `Origin: null` and the page would refuse its own button. Approving signs a receipt with an Ed25519 key kept in the state directory (`ask --state DIR`, default `~/.hearth/payment-approvals`, key mode 0600) for exactly those details and appends it to `approvals.jsonl`. Each line of that journal carries the SHA-256 of the line before it, so an edited or removed line is detected. The journal keeps a hash of the token, never the token.

Approving moves no money. `redeemReceipt(stateDir, approvalId, intent)` is the only way a payment executor may use an approval. It verifies the journal chain and the signature, requires the exact same details and an unexpired receipt, refuses one already redeemed, and records the redemption in the same locked journal write.

No executor exists yet. When one is built it must:
- spend only when it holds a valid, unredeemed receipt for the exact intent, and never on a model request or tool call alone;
- run as a never-replayed step that the model cannot start or retry;
- keep wallet keys and provider credentials out of the guest, under a short-lived grant;
- journal the attempt and its outcome, and treat an interrupted or unconfirmed spend as uncertain, never re-sent: a second spend needs a new decision and a new receipt;
- not treat an HTTP 200 or a chain "submitted" status as settlement;
- come with red proofs that spending without a valid unredeemed receipt, and re-sending an uncertain spend, both fail.

## Durable contract

`root/<id>/<candidate-sha>/` is a preserved version, never an overwritten mutable approved slot:

- `plan.json`: canonical authoritative hearth.integration.v1 plan.
- `input.schema.json`, `output.schema.json`: strict schemas, regenerated and compared on every load.
- `src/operation.ts`: deterministic typed wrapper calling the JSON-plan runtime, never evaluated by the factory.
- `manifest.json`, `mcp.json`, `README.md`, `provenance.json`: tool entry, client transport metadata, scope and minter/source evidence.

An exact digest covers all eight source files. Every read checks the complete fixed file set, canonical sources and generated wrapper. Approval is a separate immutable `root/.approvals/<sha>.json` receipt, bound to that digest. `serve` and every call verify approval and sources again; edits after approval are refused. A changed plan/provenance produces a new version requiring a new explicit approval. Keep both source versions and receipts.

`call` is the dedicated served-MCP consumer used by Hearth’s builtin `integration_run`. It verifies the approved artifact/input, starts its owned `serve` subprocess, initializes it, lists and checks its sole approved tool/schema, calls it, and validates the returned output. It then closes the server’s input and joins the child. Its own stdin may already be closed: all inputs are command arguments. There is no registry or arbitrary server/command selection. `run` remains the direct local JSON interpreter path.

`inspect --client true` prints a ready-to-adapt absolute client entry; artifact mcp.json uses `.` as a portable template. No client configuration is installed or modified. The wrapper can be imported by TypeScript consumers with this package resolvable; its `operation(artifactDirectory, input, options)` calls `runArtifact`, binds its expected plan SHA, and receives schema-validated output. Passing a different approved plan to a wrapper is refused before browser startup. There is no arbitrary generated function execution.

Schemas are deliberately small: all object fields required, additionalProperties false, input strings with maxLength ≤1024, output strings ≤2000 or string arrays ≤50. Optional minLength, minItems and string enum are supported. Unknown schema keywords are refused. Actions ≤16; fields ≤12; origins ≤8; requests ≤64 per browser session; action timeout 10 seconds; approved run deadline 30 seconds. Query keys and input/output names use lowercase identifiers. Input/literal bindings are data, URL-encoded for query parameters and passed to locator.fill as text.

`navigate` takes `{origin,path,query:{key:{input:"field"}|{literal:"text"}}}`. `fill` takes `{selector,value:binding}`; `click` takes `{selector}`. `extract` takes `{field,selector,maxChars,maxItems?,emptySelector?}`. Each output field needs exactly one extraction. Scalar extraction requires exactly one match; arrays take the first maxItems DOM matches; oversized text fails. To support zero results, inspect the site’s visible no-results state and add `emptySelector`, using the same stable selector shape. It is allowed only on arrays with `minItems` omitted or 0. The runtime waits for result matches or that visible marker and returns `[]` only when there are zero result matches and exactly one visible empty marker. Missing both still produces selector diagnostics; a hidden marker does not count. Multiple visible empty markers are ambiguous, and result matches alongside a visible empty marker fail with `EMPTY_STATE_CONFLICT`. Without an `emptySelector`, missing result matches remain a failure even when the schema permits an empty array. Adding this inspected condition creates a new artifact version that requires approval. Snapshot output is capped at 16,000 characters and reports truncation. No model can introduce a new action by adding code fields.

The request route validates origin and method before dispatch, fetches with zero redirects/retries, and only fulfills nonredirect responses. This explicit redirect refusal is necessary because ordinary browser routing does not inspect every redirect hop. Unsupported assets fail the whole operation; do not loosen the origin list just to make a page work. Fresh ephemeral contexts block service workers; additional pages, downloads and WebSockets fail. Context/browser work is awaited on completion, cancellation and transport shutdown.

## Verification

```sh
npm test
HEARTH_BROWSER_EXECUTABLE='/absolute/existing/chrome' npm test
npm run check
```

Without an explicit test browser, browser fixture tests are **skipped**, not passed. Full tests exercise an actual stdio mint/form journey, explicit CLI SHA approval, multiple served inputs, tamper refusal, blocked POST/foreign asset/redirect, selector diagnostics, inspected zero-result evidence and cancellation/EOF cleanup. Only loopback servers are used. Tests exclude a narrowly identified unrelated desktop port probe (`HEAD /`, Host localhost, no User-Agent) from browser-target counts and report that probe count.

This local approval receipt is not Hearth remote publication, a registry entry, signed candidate attestation or a remote VerifiedCandidate proof. Publication through Hearth's verified path remains a separate operation with its own real evidence. The factory does not deploy, publish or claim remote verification.

## Hearth builtin configuration

`integration_run` uses the existing person-bound machine command boundary. The operator sets the optional command in Hearth Control’s `control.toml`; that command executes on the guest machine:

```toml
[tools]
integration_factory = "env HEARTH_BROWSER_EXECUTABLE=/usr/bin/chromium node /opt/hearth/tools/hearth-integrations/bin/hearth-integrations.mjs"
```

The guest must already have Node, this package/dependencies, an installed browser, and the approved artifact/version plus its local receipt. The configuration is an operator-owned shell command, like the debug adapter; the agent cannot supply or override it. Omission disables execution. The agent supplies only `artifact` (an absolute version directory, at most 4096 UTF-8 bytes without control characters) and `input` (at most 12 lowercase identifier fields, each a string of at most 1024 characters, at most 16 KiB serialized JSON). Values are shell-quoted as data, and the configured command receives `call --artifact ... --input ...`. No factory or browser is executed in the Control process environment.

The builtin is Outside, changing, machine-bound and ReplayNever: a person approves each call even in auto mode, and it never automatically reruns. Runtime/transport failures report possible dispatch and require reconciliation. The call client has a 45-second deadline; cancellation and deadline notify the owned server, close its pipe and join it, with bounded TERM/KILL fallback if it does not exit. The existing remote runner owns process-group cleanup and a 60-second boundary. A failure cannot establish that page actions did not run. None of this auto-approves artifacts or proves all effects of a site.

Interactive minting still uses an external local MCP client (Codex/Claude Code/Cursor); `integration_run` only calls approved generated integrations. It is not a builtin minter bridge. No client configuration, guest install or publication occurs automatically.
