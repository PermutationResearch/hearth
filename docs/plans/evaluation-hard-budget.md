# Evaluation-only funding

This is an opt-in service mode for a disposable evaluation target. Existing
service configurations keep their model behavior. Enabling this mode is not a
production rollout or physical-host qualification.

## Authority and limits

Set `evaluation_only = true`, configure exactly one model route, and select its
name explicitly as both `default_model` and `compressor_model`. Every built-in
model generation then requires a live grant for its server-owned person, team,
machine and pinned model binding. Native/external provider execution is refused
in this mode. Model keys remain in the service's configured route; grant
requests cannot supply or select an alternative credential.

A grant has explicit positive limits: at most 500,000 tokens for the complete
pilot and 50,000 per source thread, and a lifetime of at most 24 hours. Each
thread also needs its own explicit positive `token_budget` of at most 50,000.
Evaluation runs retain their explicit positive `budget_tokens` and enforce it
at dispatch in addition to the grant and source-thread limits. All arms,
follow-up requests and attempts share these allowances. Compression counts too.

A grant is issued only on a fresh machine with no threads or grant history.
There is one grant for that machine's lifetime. Revoking or exhausting it cannot
silently replace it with another grant and reset the pilot ceiling. An explicit
new pilot needs a separately authorized fresh target.

## Reservation and uncertainty

PostgreSQL locks the source thread and grant while reserving a full call bound
before dispatch. It checks the grant, source-thread and, when present, evaluation
run allowance. The pilot serializes calls funded by one grant: a pending or
uncertain call blocks further dispatch through that grant. Dropping a future or
losing a process leaves the reservation intact. A new process cannot spend
around it.

Complete measured usage at or below the bound settles once and releases unused
reservation. Missing, malformed or above-bound usage retains the hold and makes
the reply unusable. The response cannot authorize tools. An uncertain result is
not an invitation to retry with another key or grant. This initial path offers
revocation and evidence, not an automatic unknown-spend refund.

The bound is the configured `context_window_tokens` **under its existing
operator contract as the upstream's total billable input + output + cache upper
bound**. It is not a bytes/4 estimate or a local declaration that alters a remote
provider. Unknown capacity denies generation. Protected Chat and Responses
requests additionally send the configured output cap; legacy requests retain
their prior omission. A route that cannot enforce the declared full-call bound
is unsuitable for a hard-cap paid evaluation. Qualification with the scripted
provider does not qualify an arbitrary paid endpoint.

## API

A signed-in machine editor uses:

- `POST /api/v1/teams/{team}/evaluation-grants`
- `GET /api/v1/teams/{team}/evaluation-grants`
- `POST /api/v1/teams/{team}/evaluation-grants/{id}/revoke`

These operations require the protected runtime. They derive the person from
authentication. Team membership does not share grants, and a grant UUID is a
reference, not a bearer credential. Issuance and revocation audit the grant and
its limits without provider secrets. Use the normal authenticated API and CSRF
handling.

Issue before creating the first thread:

```json
{
  "machine": "security-pilot",
  "model": "pilot",
  "token_limit": 500000,
  "thread_token_limit": 50000,
  "lifetime_secs": 3600
}
```

Every thread request includes `"token_budget": 50000`. The source-thread
allowance includes its normal turns, compression and evaluation usage. The
native eval's original preflight estimate still helps reject undersized runs,
but the actual grant/run reservations are what prevent further dispatch.

## Qualification and pilot

Component tests use a scripted provider, an isolated PostgreSQL cluster and
fresh fake-host identities. Retain red proofs by removing the new admission in
an isolated mutant and showing a missing/exhausted-grant test observes an
unexpected upstream request. Run transport tests for explicit protected output
limits and preserved legacy request fields. Exercise both fresh migrations and
an upgrade from schema 62, including the restricted serving role.

The actual pilot needs a new empty test team with only its runner and one fresh
machine on coordinated fcnest. Do not reuse a development or production target.
Before allocation, satisfy the existing owned-resource capacity guard, verify
boot/network/host prerequisites and use the protected service/configuration.
No budget reservation or skill exercise substitutes for those gates.

The user authorized isolated macOS component validation after fcnest failed to
become SSH-ready. Record that platform explicitly. fcnest execution and physical
host qualification remain separate evidence.
