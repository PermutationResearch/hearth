# Telemetry and benchmarks

Hearth is sovereign by default. A self-hosted installation sends the builder
**nothing** unless an operator turns telemetry on, and the journal, audit log
and disk stay in the customer's PostgreSQL and ZFS. This page is the policy;
[the v1 contract](../contracts/telemetry-v1.md) is the wire format.

## Defaults

| Setting | Default | Effect |
|---|---|---|
| `[telemetry]` section absent | Off | No export, no builder endpoint |
| `/metrics` | Dark unless a bearer token is configured | Customer's control plane only |
| OpenTelemetry traces | Off unless `OTEL_EXPORTER_OTLP_ENDPOINT` is set | Customer's collector |
| Metadata batch | Off until a consent row exists | Local aggregation only |
| Content donation | Off, per export | Preview, redaction, explicit approval |

Tracing and metrics are documented in [tracing](tracing.md) and
[monitoring](monitoring.md) and are unchanged by this policy.

## What may leave an installation

Only operational metadata, from the control plane:

- operation name, bounded duration histogram, outcome class
- Hearth version and commit, platform architecture
- model family and provider kind, bundled tool name
- guest image id, host size bucket
- a rotating tenant pseudonym and a day-granular date

Never: prompts, tool arguments or output, file contents or paths, thread or
message identifiers, user/team names or emails, IP addresses, wallet
addresses, provider keys, request bodies, or free text of any kind.

The journal is evidence for the customer. It is never an analytics source, and
no export reads `thread_events` or `audit_events`.

## Consent

- Off by default; a row in the database and a `telemetry.consent` journal event
  are required before the first export.
- Scoped (`metadata`, `donation`), versioned, and revocable from the same
  screen that turned it on.
- Revocation stops the next export. It cannot recall already published
  aggregates, and the UI says so before the first export.
- A donation export shows the exact payload, applies the active redaction
  profile, and needs an explicit approval naming that export.

## Aggregation, retention, sale

- The control plane aggregates locally into fixed buckets; raw events do not
  leave, including in the managed tier.
- Exports are bounded batches with a size cap, retried with backoff. An export
  with an ambiguous acknowledgement is not retried; it stays local and visible.
- Published reports are percentile bands over **at least 20 independent
  tenants per cell**, with no customer-level rows and no dimension combination
  that isolates one customer. Small cells merge or stay unpublished.
- Raw events are not sold, and no per-customer data is sold.
- Managed (Hearth-operated) installations are a processor under a DPA with the
  same schema, the same content exclusion, and a stated short retention.

## Customer benefit first

Before any export exists, the customer gets a **Benchmarks** view from data they
already hold: per-operation p50/p95, phase breakdown, uncertainty and approval
rates, and cost per model. The point of the programme is that the customer can
measure their own fleet; the builder's aggregate dataset is a by-product of
explicit consent, not the purpose.

## How this is checked

[`contracts/telemetry-v1.md`](../contracts/telemetry-v1.md) and
[`fixtures/telemetry-v1/`](../fixtures/telemetry-v1/) define the allowed fields
and the forbidden-key list. `scripts/telemetry_schema_check.py` validates the
fixtures; a valid batch must pass and every invalid fixture must be refused
with a reason. The implementation must keep that check green and keep the
forbidden list in the schema, not only in prose.

## Changing this policy

Any addition to the schema, the consent scopes, the retention or the sale rules
is a decision in [the plan](../plans/opt-in-benchmarks.md), reviewed with the
forbidden-key list and a refreshed fixture set. Do not add a field because it
is convenient to export; add it because the customer benefit or the published
report needs it.
