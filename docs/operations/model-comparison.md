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

When older completed calls have token counts but no price, spending is unknown
and new reservations are refused. A team owner who has explicitly accepted
starting estimates now can make a one-time, audited baseline:

```http
POST /api/v1/teams/{team}/gateway-budgets/unpriced-baseline
Content-Type: application/json

{"acknowledge_completed_unpriced_usage": true}
```

Those completed calls remain unpriced in the ledger and are excluded only from
the unknown-cost admission check. Known costs still count for the month, and
unfinished calls or new unpriced calls still block reservations. The baseline
cannot be moved; the budget response reports its cutoff and the count of
completed unpriced calls across the team's history.
Configure estimated model rates before setting it so new usage is priced.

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

For self-hosted installations, ChatGPT plan usage can be enabled for specific
OpenAI Responses comparison routes. Configure routes with
`kind = "openai-responses"`, `base_url = "https://api.openai.com/v1"`, no
`key_file`, positive estimated prices and an explicit token bound. Then add:

```toml
[comparison.chatgpt_plan]
store_dir = "/var/lib/hearth/chatgpt-plans" # existing private directory, mode 0700
host_id = "00000000-0000-4000-8000-000000000001" # unique UUID per installation
account_slot = "00000000-0000-4000-8000-000000000002" # stable slot ID
routes = ["plan-model-a", "plan-model-b"]
```

Replace both example UUIDs with persistent unique values. Each person signs in
to Hearth and runs `hearth chatgpt connect`; their browser asks them to choose
an account and grant ChatGPT plan usage. `hearth chatgpt status` shows the
connected account, and `hearth chatgpt disconnect` clears local credentials
and reports whether OpenAI confirmed revocation. Manage plan usage at
https://chatgpt.com/settings/usage. A person cannot use another person's grant.
If a refresh cannot complete, reconnect; do not copy the Codex CLI login file.

Configured prices are estimates used for Hearth's limits and ledger, not a
statement of what a subscription provider billed. A zero-priced or unbounded
route is not admitted by this comparison path. Comparison is unavailable in
evaluation-only mode, whose separate grants are bound to a single model route.
OpenAI's ChatGPT plan access for paid or remotely hosted products may require
additional approval; check OpenAI's current eligibility before offering it.

## Owned AMD CPU-attested comparison routes

Owned SNP routes are configured separately from ordinary models and are offered
only to the comparison tool. They never fall back to an ordinary model route.
Each call, including synthesis, reserves and settles against the initiating
person's thread, team and person limits. Missing or invalid usage retains the
reservation. The approval event records the endpoint, launch measurement,
minimum TCB policy, route fingerprint and transport fingerprint; changes to
those settings require a new approval. Credential and CA contents are loaded
at startup and are not written into the event. Restart after changing them.

Install the Research Chat `owned-snp-hearth.mjs` executable beside its
`owned-snp-transport.mjs`, together with the separately built AMD verifier.
Then configure the following inside `control.toml`, replacing every example
with operator-approved values:

```toml
[comparison.owned_snp]
bridge = "/opt/research/owned-snp-hearth.mjs"

[[comparison.owned_snp.routes]]
origin = "https://owned-inference.example"
ca_file = "/etc/hearth/owned-snp-ca.pem"
credential_file = "/etc/hearth/owned-snp-token"
verifier = "/opt/hearth/bin/owned-snp-verifier"
measurement = "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000"
minimum_tcb = "1"
minimum_launch_tcb = "1"

[comparison.owned_snp.routes.model]
name = "owned-a"
kind = "openai-compatible"
base_url = "http://127.0.0.1:1/v1" # unused: this route is comparison-only
model = "local-model"
context_window_tokens = 32000
max_output_tokens = 1024
timeout_secs = 90
input_usd_per_mtok = 1.0
output_usd_per_mtok = 1.0
cache_read_usd_per_mtok = 1.0
cache_write_usd_per_mtok = 1.0
```

Choose distinct names from all normal models. The credential must be a private
regular file with at least 32 bytes; its contents are passed to the helper over
stdin, never in process arguments or approval events. The helper, its adjacent
module, the verifier and configuration are trusted operator-managed code. The
backend must enforce the forwarded output limit and report `prompt_tokens` and
`completion_tokens`. It may report cache writes as `cache_creation_input_tokens`
or `prompt_tokens_details.cache_write_tokens`; configure their estimated price.
These counts are backend-reported, not proven by CPU attestation; a faulty or
dishonest backend can underreport them. A route result reports `amd-sev-snp-cpu`: this does not establish workload,
model-weight, GPU or answer integrity. `requireVerified: true` continues to
refuse because CPU evidence alone does not meet that stronger contract. Do not
activate a route before qualifying the real host, measured guest, confined key,
collateral and backend behavior as described in Research Chat's owned-hardware
contract.

The built-in agent can see the question and context before requesting this tool,
using the thread's configured model. Conversation history and approved arguments
are also stored in Hearth, and optional Sentinel inspection is a separate data
transfer. CPU-attested comparison calls do not make those other paths private.
The first selected route synthesizes all opinions, so placing an ordinary model
first sends the owned model's answer to that ordinary provider.
