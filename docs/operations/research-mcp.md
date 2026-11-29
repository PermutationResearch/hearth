# Research runs over MCP

A thread can ask a research server for one market comparison and get back
exact figures, citations and a commit receipt. The research server is the
market desk's (`web/market-desk/research/hearth-mcp-server.mjs` in the
hyper-stigmergic-morphogenesisII repository). It fetches the public data,
pins the evidence, does the decimal arithmetic and saves the run. Hearth
calls it over MCP and keeps the receipt in the thread's journal.

This is the control plane's first live MCP caller. The transport is
`crates/hearth-mcp-http`, around the protocol-only client in
`crates/agent/tools/src/mcp_protocol.rs`.

## Tools

Both are offered only when `[research]` is configured, and both run on the
control plane, not on the thread's machine.

| Tool | What it does | Class |
|---|---|---|
| `compare_venue_prices {question, polymarket_query?}` | Backpack and Hyperliquid BTC perpetual prices plus Polymarket markets, in one bounded batch. The reply carries `saved`, the receipt, and the figures the model may quote. | inside, no changes, replay safe |
| `verify_research_run {run_id}` | Reopens a saved run from its pinned snapshots and says whether the calculation and receipt reproduce. | inside, no changes, replay safe |

The control plane adds `caller_thread` (the thread's id) to every
comparison, so the run on the research side points back at the thread. The
model cannot set it.

The control plane does not take the reply on trust. A reply that says
`saved: true` must carry a receipt for the same run, with SHA-256 `id` and
`output_sha256`, and the receipt id must match the one beside the figures.
Anything else becomes a tool error and is never shown as saved. An unsaved
run that carries a receipt is refused too.

A comparison is an outside call and waits for a person's approval in every
mode. Its `question` and `polymarket_query` are text the model writes, and
they leave the control plane for a server that queries public providers with
them, so an unapproved comparison could carry thread content out. A
comparison cut short by a restart is never run again; ask for it again if
it is still wanted.

A verification runs without approval. It sends only a run id the research
server issued, reads no market data, and may run again after a restart.

## Configuration

```toml
[research]
url = "http://127.0.0.1:8131/mcp"
token_file = "/etc/hearth/research-mcp.token"   # mode 0600
timeout_secs = 45                               # default
allow_plain_http = false                        # default
```

- `url` must be `https`, or `http` to a loopback host. A control plane in a
  VM that reaches its host through a gateway name (Lima's
  `host.lima.internal`, say) needs `allow_plain_http = true`. That sends the
  bearer token in clear over the VM's NAT link, so turn it on only for a
  link like that.
- `token_file` holds the bearer token: at least 32 visible ASCII characters.
  Startup fails if others may read the file.
- Redirects are never followed. Replies may be JSON or an SSE stream containing the matching JSON-RPC response. The entire response is bounded to 2 MiB; server-initiated requests and stream resumption are not supported.

## Running the research server

On the machine with the market desk:

```sh
cd web/market-desk
node research/hearth-mcp-server.mjs
```

It listens on `127.0.0.1:8131` by default (`HEARTH_RESEARCH_MCP_HOST`,
`HEARTH_RESEARCH_MCP_PORT`). The first start writes a token to
`$MARKET_DESK_HOME/hearth-mcp.token` (default `~/.market-desk`, mode 0600).
Copy it to the control plane's `token_file`. The server refuses requests
without the bearer and requests that carry an `Origin` header, and runs at
most two comparisons at a time. A third call waits in a short queue (two
places, up to 30 s) instead of failing, because a refused agent retries and a
retried comparison is a duplicate saved run. The result carries `queued_ms`.
Only a call beyond the queue, or one that waited the full 30 s, gets a tool
error, and neither has started a batch. A call whose thread disconnects while
queued leaves the queue and never runs. 30 s of waiting plus a batch (12 s per
source at most) fits inside the 45 s default `timeout_secs`.

Runs are saved in `$MARKET_DESK_HOME/research-runs.sqlite`, the store the
market desk's own research workspace uses. A run a thread started reopens
there as well.

## Research surfaces

The market-desk research chat is the main research surface (owner decision,
2026-11-08). The data, the run store and the cards live there, and so will the
registry of research servers: one registry at the desk, not one per chat.
Hearth is a client of the desk over this MCP bridge. Its journal records the
receipt and the calling thread, and its approval step holds each comparison.
It gets whatever the desk registers. If Hearth later passes its production
gates, the registry's configuration format can move with it. Both refer to the
same saved run store, but their conversations and permissions are not shared.
Opening a run in the desk does not transfer its chat to Hearth.
For a reproduced venue comparison, Hearth renders the saved order book, macro
board, prediction markets and comparison table as native cards from structured
data; it does not run server HTML. Large evidence may exceed Hearth's bounded
reply and must be opened in the desk. Neither surface independently verifies
the server's evidence; verification replays the server's retained data.

## Limits

- Hearth journals the receipt and returned cards, not the complete pinned source
  snapshots. Reproduction requires the research server's store.
  `verify_research_run` asks the server; it does not recompute in Hearth.
- Venue-comparison cards are rendered in Hearth from reproduced evidence. Other
  market-desk research tools and their visuals are not yet exposed by this bridge.
- One comparison exists today (BTC across Backpack, Hyperliquid and
  Polymarket).
