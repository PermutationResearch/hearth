# Connect an existing coding agent

An existing MCP-capable coding agent, such as Codex, Claude Code or Cursor, is the minter. The factory has no model dependency, provider selection, prompt loop or API key. Add a local stdio MCP server using your client's existing configuration UI/file. These are examples, not installer commands; the factory never edits client configuration.

Replace every path and origin explicitly. Use an existing installed Chrome/Chromium path if the pinned Playwright browser is unavailable. No browser downloads happen automatically.

Claude Code / Cursor JSON stdio entry:

```json
{
  "mcpServers": {
    "hearth_minter": {
      "command": "/absolute/path/to/node",
      "args": [
        "/absolute/hearth/tools/hearth-integrations/bin/hearth-integrations.mjs",
        "mint", "--root", "/absolute/operator-owned/integrations",
        "--origins", "[\"https://public.example\"]"
      ],
      "env": {
        "HEARTH_BROWSER_EXECUTABLE": "/absolute/path/to/installed/chrome"
      }
    }
  }
}
```

Codex's equivalent local MCP entry (merge using its normal settings mechanism):

```toml
[mcp_servers.hearth_minter]
command = "/absolute/path/to/node"
args = ["/absolute/hearth/tools/hearth-integrations/bin/hearth-integrations.mjs", "mint", "--root", "/absolute/operator-owned/integrations", "--origins", '["https://public.example"]']

[mcp_servers.hearth_minter.env]
HEARTH_BROWSER_EXECUTABLE = "/absolute/path/to/installed/chrome"
```

Ask the existing agent to use browser_open, browser_snapshot, browser_fill and browser_click to inspect the reviewed public site, then draft_check and draft_write for a bounded plan. For a search that can have no matches, inspect its visible no-results state too and bind that stable selector as the array extraction’s `emptySelector`. An absent results selector alone is not empty-result evidence. These tools cannot approve candidates. Review the candidate folder yourself and run the CLI approve command with its exact inspected SHA.

For an approved integration, `inspect --artifact /absolute/version-directory --client true` prints a JSON stdio configuration with real absolute factory and artifact paths. Add `env.HEARTH_BROWSER_EXECUTABLE` if needed. `serve` exposes exactly one tool: the manifest's id, with the plan's strict input/output schemas. Its runtime has no model or provider calls.

Each client must support newline-delimited MCP stdio JSON-RPC. Initialization and tools/list do not start a browser. The next explicit browser tool or approved integration call starts an owned browser. EOF, SIGINT, SIGTERM and MCP cancellation join active work and close owned sessions. Up to two approved calls run concurrently; mint inspection is serialized. A busy call fails explicitly instead of joining an unbounded queue.

## Hearth built-in agent

Hearth's built-in agent does not currently have a generic stdio MCP client; the JSON entry above is not a Hearth Control configuration. When an operator has made Node, this package, and the browser available in that agent's workspace, its existing command tool can invoke the CLI `check`, `draft`, `inspect`, and approved `run` commands. Existing command admission still applies. Use an MCP-capable client for interactive browser minting in this slice. Adding a built-in MCP browser bridge is a separate integration; no such bridge is installed here.


## Calling from Hearth's builtin agent

The builtin `integration_run` is a dedicated consumer of an approved integration's served MCP tool. It does not expose minting. An operator sets `[tools].integration_factory` in the Hearth Control `control.toml` configuration to the command already installed on the guest, for example `node /opt/hearth/tools/hearth-integrations/bin/hearth-integrations.mjs` (use `env HEARTH_BROWSER_EXECUTABLE=/usr/bin/chromium ...` when needed).

The agent supplies an absolute approved version directory and its bounded string input object. Hearth quotes those data arguments and invokes `call` through its existing person-bound MachineCommand/process-group runner. A person approves every call; it is never replayed. The CLI verifies local approval, then starts and joins its own `serve` child while speaking initialize/tools-list/tools-call over stdio. Its own stdin can be `/dev/null`. The guest needs Node/package/dependencies/browser and artifact/receipt already available; this bridge installs nothing and never executes a local Control-plane browser.
