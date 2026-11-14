# Approved model comparisons

The built-in agent can compare two or three operator-configured model routes.
It asks a person to approve the question, context, model names, and optional
Sentinel request. The first model is called again to synthesize the answers.
The answers and synthesis are unverified opinions; the comparison does not
fetch research sources or establish that claims are true.

Enable the tool explicitly in `control.toml`:

```toml
[comparison]

[comparison.sentinel]                  # optional
url = "http://127.0.0.1:3000"         # HTTPS required outside loopback
key_file = "/etc/hearth/sentinel.key"  # private regular file, mode 0600
timeout_secs = 10
```

Configure at least two `[[models]]` routes with explicit positive prices and
`context_window_tokens` bounds. Those bounds must cover all billable input,
output, and cached tokens in a call. The selected route configuration is
fingerprinted when the person approves the tool and checked again before
dispatch. A changed route requires a new approval.

The thread needs an explicit token budget. A team owner must also set both a
team and a person spending limit for the current UTC month, in microdollars:

```http
PUT /api/v1/teams/{team}/gateway-budgets
Content-Type: application/json

{"person_id": null, "limit_micros": 10000000}
```

Repeat with `person_id` set to the thread starter's UUID. An owner can read
the current limits at the same path with `GET`. These authenticated API
requests use the same session and CSRF rules as the rest of Hearth.

Before every model call Hearth reserves the configured maximum token and
monetary exposure against the thread, team and person. Calls are on the model
ledger as `comparison`; measured usage releases the unused reservation. If a
call is interrupted or usage is unknown, its reservation is retained rather
than treated as free. Current team deny rules are checked again before each
call. The tool is not automatically replayed after a restart.

Sentinel is called directly from the control plane using its own protected API
key. The key is not given to the agent or sent through the research MCP
bridge. Inspection is observe-only and advisory; a degraded or unavailable
inspection is reported as such. Reputation is a lookup for the explicitly
approved subject, not a verification of the model's claims.
`timeout_secs` bounds Hearth's request; Sentinel's own inspector timeout is a
separate service setting and can still cause a degraded result.

Configured prices are estimates used for Hearth's limits and ledger, not a
statement of what a subscription provider billed. A zero-priced or unbounded
route is not admitted by this comparison path. Subscription-backed Codex
sessions need a separately qualified model adapter; the live test fixture is
not a production adapter. Comparison is unavailable in evaluation-only mode,
whose separate grants are bound to a single model route.
