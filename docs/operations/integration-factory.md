> **Current limitation (2026-11-01):** The local approval receipt is not a security boundary against an agent with the same OS access: it can be forged, and the agent chooses the artifact path. The qualified guest network policy drops egress, so the public-site example requires separately provisioned connectivity. Treat origin restrictions here as workflow controls, not operator-enforced isolation.

# Local browser integration factory

Hearth owns the factory in `tools/hearth-integrations`. An existing MCP-capable coding agent, such as Codex, Claude Code or Cursor, mints integrations using local stdio MCP browser/draft tools. The factory does not start a second model runtime, select a provider, request model credentials or spend inference API funds.

The first slice is deliberately public read-only: exact operator-approved HTTP(S) origins, GET/HEAD requests, query navigation, stable role/name/testId selectors, bounded fill/click steps for GET forms, and bounded text extraction. Login, 2FA, write workflows, HTTP API reverse engineering, arbitrary JS/evaluate, code injection, selector healing, autonomous repair and automatic retries are unsupported. Redirects, extra pages, downloads, service workers and WebSockets are blocked rather than accommodated by weakening policy.

## Operator workflow

1. Read the package [README](../../tools/hearth-integrations/README.md), choose the actual public site/origins, and configure a local minter MCP entry from [client examples](../../tools/hearth-integrations/examples/clients.md). Reuse an installed browser; the runtime never downloads one. Node 22+ and Playwright 1.63.0 are required.
2. Have the existing coding agent inspect the public site through browser_open, browser_snapshot, browser_fill and browser_click. It drafts a parameterized hearth.integration.v1 JSON plan using draft_check and draft_write. The host Guardian validates before dispatch and compilation. Those tools cannot approve.
3. Inspect the generated version directory, its authoritative plan, strict input/output schemas, deterministic TypeScript wrapper, origins and provenance. Run `inspect --artifact <absolute-version-directory>` to get the exact candidate SHA. Inspect failure means the artifact is not canonical; do not approve it.
4. The local operator runs `approve --artifact <absolute-version-directory> --sha <inspected-sha> --operator <name>`. An explicit matching SHA is required. Approval preserves an immutable receipt under the artifact root's `.approvals` directory; no mutable approved override exists.
5. Use `run --artifact ... --input '{...}'` or `serve --artifact ...`. The served MCP tool uses the manifest id and exact strict input/output schemas. `inspect --artifact ... --client true` prints an absolute client entry; adapt it through the client's normal settings flow. The factory does not install client configurations.

All commands above use `node tools/hearth-integrations/bin/hearth-integrations.mjs <command>`. A changed plan produces a distinct preserved version and needs explicit approval. Sources and approval are checked on startup and each run; editing an approved artifact makes it fail closed. Runtime interprets the JSON plan, never generated model JavaScript. `src/operation.ts` is a generated typed wrapper around that same approved runtime.

## Boundary and failures

Guardian means deterministic policy plus explicit review, not a model-based security verdict. GET can have site-specific effects; this request policy cannot prove all effects of a site and is not a general browser sandbox. The trusted boundary is the local operator's CLI/filesystem authority. A process with the same OS permissions could invoke approval or forge a receipt; the MCP tool split is not a hardened separation against that authority. Keep the artifact root and approval CLI under the intended operator's control.

The browser uses a fresh ephemeral context, with no shared profile or persisted credential store. HTTP routing validates method and exact origin before dispatch and uses `route.fetch` with zero redirects and zero retries before fulfilling a nonredirect response. This explicit redirect refusal avoids Playwright's first-hop-only route interception behavior. Unsupported assets fail the whole run. Do not broaden approved origins merely to clear an error.

Every run/session owns and joins its work. Browser startup is lazy; initialize and tools/list need no browser, model credential or external network. Completion, cancellation, EOF, SIGINT and SIGTERM close owned browser work. Approved runs have a 30-second deadline, 10-second action timeouts, at most 16 declarative actions and 64 HTTP requests. Mint inspection is serialized; served MCP permits at most two calls. Cancellation cannot roll back already dispatched page actions. Structured diagnostics carry the action index and possiblyDispatched where relevant; selector breakage requires review and a new draft, with no silent repair or retry.

Array extraction can return `[]` through an inspected `emptySelector` on schemas whose `minItems` is omitted or 0. This uses the same stable role/name/testId selector shape as result extraction. Zero rows plus exactly one visible empty marker establish an empty result; hidden markers do not count. Missing both result and empty selectors still fails with diagnostics, and result matches alongside a visible empty marker fail with `EMPTY_STATE_CONFLICT`. Inspect the site’s actual no-results state before adding this condition. A plan without `emptySelector` retains strict missing-results behavior; adding it creates a new version requiring approval.

Local approval is separate from Hearth's verified publication path. This factory creates no remote publication, registry registration, VerifiedCandidate attestation or proof of remote verification. If publication is later requested, route the exact reviewed artifact through the actual Hearth verification/publication operation and report only the evidence it returns.

## Local verification

From `tools/hearth-integrations`, run `npm test` for deterministic unit/stdio checks. Browser tests are explicitly skipped unless `HEARTH_BROWSER_EXECUTABLE` names an existing Chrome/Chromium binary. With that environment variable set, `npm test` runs the full local loopback fixture journey, including MCP mint inspection, a parameterized GET form, Guardian refusals, explicit CLI digest approval, served MCP with multiple inputs, artifact tamper refusal, blocked POST/unknown-origin assets/redirect, selector diagnostics, explicit zero-result evidence and cancellation/EOF cleanup. `npm run check` runs syntax checks. No test uses external sites, model APIs or login.

A local desktop may probe listening ports using `HEAD /` with Host localhost and no User-Agent. The fixture reports those unrelated probes separately and asserts that browser-origin requests to the unapproved asset and redirect target never arrived.

The package uses built-in Node tests and pinned ESM dependencies. Do not run a browser installer or download Chromium merely to run these tests; use an already installed browser or report browser verification skipped. Preserve at least 1 GiB free disk during local work.

## Built-in Hearth agent access

Hearth Control has no generic stdio MCP client in this slice. Its existing command tool can invoke the factory CLI when an operator provides the package, Node and browser in that agent's workspace; existing command approval remains authoritative. Interactive browser minting uses an MCP-capable client. The client guide distinguishes these paths; no built-in MCP browser bridge or remote guest dependency installation is implied.


## Builtin approved-integration consumer

The optional `[tools].integration_factory` setting in the operator’s Hearth Control `control.toml` enables `integration_run` for the builtin agent. It is trusted operator configuration, like the debug adapter, and defaults to absent. Example:

```toml
[tools]
integration_factory = "env HEARTH_BROWSER_EXECUTABLE=/usr/bin/chromium node /opt/hearth/tools/hearth-integrations/bin/hearth-integrations.mjs"
```

This command runs on the thread's already authorized machine. That guest must have Node, this package and dependencies, an existing browser, the exact approved artifact/version and its local receipt. The agent chooses only an absolute `artifact` path and a bounded flat string `input` object; it cannot select a factory command. Paths are capped at 4096 UTF-8 bytes without control characters; inputs at 12 lowercase identifier fields, 1024 characters per value and 16 KiB serialized JSON. Hearth quotes both agent-selected values and dispatches the configured `call` command through its existing person-bound MachineCommand and group_script boundary. Control does not execute a local factory or browser.

The dedicated CLI `call --artifact ... --input ...` verifies the artifact/approval and input, starts its owned `serve` subprocess, initializes and lists the exact sole approved tool/schema, calls it, validates output, closes the owned pipe and joins the process. It takes all input from arguments; its ordinary stdin may already be closed. There is no generic MCP registry, arbitrary server command, model/provider call, automatic approval or retry. A 45-second call deadline and cancellation stop/join owned server work; bounded TERM/KILL fallback handles a server that does not exit. The remote runner retains its 60-second process-group cleanup boundary.

`integration_run` is Outside, changing and ReplayNever. It needs a person in ask and auto modes. Post-dispatch failure, cancellation, timeout or a lost/truncated/invalid reply preserves uncertainty and requires reconciliation rather than another automatic attempt. Interactive minting remains in the configured external MCP client; this builtin is only the approved-integration consumer and is not a builtin minter bridge. No install, deployment or publication is performed by this configuration.
