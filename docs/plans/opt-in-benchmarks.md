# Opt-in benchmarks: sovereign by default, consented data for latency and quality

**Status:** approved 2026-11-01. The owner chose **"sovereign plus opt-in
benchmarks"** over the sovereign-only stance. No code is written yet; this is
the contract the implementation must satisfy.

**Why.** Hearth records enough to answer how fast and how reliable it is, but
today none of that leaves the customer's database, and the latency table is a
nested-laptop baseline (`docs/verification/latency-matrix-2026-10-29/`). At the
same time the product's only defensible claim is sovereignty: the customer
holds the journal, the audit chain and the disk. A data business would trade
that claim for a small revenue line. This plan keeps the claim and still lets
the product improve from real use.

## Decisions

| ID | Decision |
|---|---|
| OB-1 | **Default is sovereign.** Self-hosted Hearth sends the builder nothing. Tracing and metrics stay operator-configured (`docs/operations/tracing.md`); the journal is never an analytics source. |
| OB-2 | **Metadata only, opt-in.** The first programme exports operational metadata — durations, outcome classes, versions, model family, counts. No prompts, tool output, paths, identities, addresses or free text. |
| OB-3 | **Content only by donation.** A person can share a specific latency run or eval case after a preview and the existing redaction profiles. Per-export consent, never a blanket switch. |
| OB-4 | **Sale means aggregate reports.** Published numbers are percentile bands over at least 20 independent tenants per cell, with no customer-level rows and no combination that re-identifies one. No raw events, no per-customer data, no model-provider breakdown below the floor. |
| OB-5 | **Managed tier only changes the processor.** On Hearth-operated hosts the same schema applies under a DPA; content stays excluded by default; retention is stated and short. |
| OB-6 | **Sequence after the first paying install.** The customer-facing observability page ships first because it needs no consent and proves the data is useful to them. The export and donation paths follow. |

## What the schema may contain

The wire contract is [telemetry-v1](../contracts/telemetry-v1.md); the schema
and valid/invalid fixtures are in
[`docs/fixtures/telemetry-v1/`](../fixtures/telemetry-v1/), exercised by
`scripts/telemetry_schema_check.py`. The policy page is
[operations/telemetry.md](../operations/telemetry.md).


Per event or histogram sample:

- schema version, day-granular timestamp
- rotating tenant pseudonym (HMAC of tenant id with a key rotated per period,
  never reversible by the builder)
- Hearth version and commit, platform architecture
- operation: `cold_start`, `machine_start`, `wake`, `tool_roundtrip`,
  `checkpoint`, `restore`, `thread_open`, `provider_call`
- duration in bounded histogram buckets, and the host phase marks from
  [`host/timings.rs`](../../crates/hearth-host/src/host/timings.rs) where present
- outcome class: `ok`, `failed`, `uncertain`, `denied`
- model family and provider kind (not endpoint or key)
- bundled tool name for tool operations
- guest image identifier and host size bucket (CPU/memory class)

Forbidden, by construction and by test: thread or message ids, prompts, tool
arguments, tool output, file paths, user/team names and emails, IP addresses,
wallet addresses, request bodies, provider keys.

## Consent

- Stored in PostgreSQL and journaled (`telemetry.consent`) with scope
  (`metadata`, `donation`), actor, time and version.
- Default: absent. Nothing is sent without a row.
- Revocation stops future exports immediately; it cannot recall published
  aggregates, and the UI must say so before the first export.
- A donation export shows the exact payload, runs the redaction profile, and
  requires an explicit approval naming that export.

## Aggregation and transport

- The control plane aggregates locally into fixed histograms; raw events never
  leave, including the journal.
- Export goes to an operator-configured endpoint (their collector) first. The
  builder's endpoint exists only in the managed tier, with the same schema.
- Bounded batch size, retry with backoff, no retry of an export whose
  acknowledgement is ambiguous; failed exports stay local and visible.
- No new guest egress: this is a control-plane feature.

## Sale

- Reports only: latency percentile bands, reliability and uncertainty rates,
  model-family comparisons, release-to-release deltas.
- Floor: at least 20 independent tenants per published cell; small cells merge
  or stay unpublished.
- Customers can see which aggregate cells their data contributes to, not other
  customers' contributions.
- Pricing and the report catalogue are a later business decision; the licence
  currently gives no data rights beyond what a contract grants.

## First output: the customer's own numbers

Before any export, ship a **Benchmarks** view from data already held: per
operation p50/p95, phase breakdown, uncertainty rate, approval mix, cost per
model, over the last 7/30 days. This is the proof that telemetry serves the
customer, and it replaces the manual latency baseline for their fleet.

## Verification

Each guard needs a red proof: export cannot include a forbidden field; consent
is required; revocation stops the next export; the aggregate floor refuses a
small cell; pseudonyms rotate; batch size is bounded; the journal is not read
by the aggregator; no guest egress is added. Interactive previews and export
payloads are expect-tested against checked-in fixtures with normalized
timestamps.

The contract check already exists: one valid fixture passes, eight invalid
fixtures are refused with a reason, and the schema fails if any forbidden name
is ever declared as an allowed property. The runtime guards above still need
their red proofs when the exporter is written.


## Non-goals

- Training rights over customer content.
- Mandatory telemetry or a degraded product without it.
- Resale of raw events or per-customer rows.
- Using the audit/journal tables as an analytics store.
- Any vendor endpoint in the self-hosted default.

## Risks and their answers

- **Re-identification through combinations.** The floor applies to the
  published cell, not the source; merge dimensions until it holds.
- **Consent fatigue or dark patterns.** Off by default, one screen, plain
  preview, revocation in the same place.
- **Drift between the schema and what is actually sent.** One serializer, one
  allowlist, expect tests, and a field-count assertion.
- **Managed tier trust.** DPA, processor role, short retention, published
  deletion.
