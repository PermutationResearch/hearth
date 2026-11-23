# Telemetry batch v1

Status: draft contract, 2026-11-01. Approved policy:
[operations/telemetry.md](../operations/telemetry.md); plan:
[plans/opt-in-benchmarks.md](../plans/opt-in-benchmarks.md). No implementation
exists yet; this document and its fixtures are the checked contract the first
implementation must satisfy.

One export is one JSON object (a batch) of metadata events. The schema is
[fixtures/telemetry-v1/schema.json](../fixtures/telemetry-v1/schema.json);
valid and invalid fixtures sit beside it and are exercised by
`scripts/telemetry_schema_check.py`.

## Batch

| Field | Type | Rule |
|---|---|---|
| `schema_version` | integer | exactly `1` |
| `generated_day` | string | UTC date, `YYYY-MM-DD`; no finer time |
| `tenant_pseudonym` | string | 32–64 lowercase hex; HMAC of tenant id, rotated per period |
| `hearth_version` | string | `MAJOR.MINOR.PATCH` |
| `commit` | string | 7–40 lowercase hex |
| `events` | array | 1–500 events |

Unknown top-level fields are refused.

## Event

| Field | Required | Rule |
|---|---|---|
| `operation` | yes | one of `cold_start`, `machine_start`, `wake`, `tool_roundtrip`, `checkpoint`, `restore`, `thread_open`, `provider_call` |
| `duration_bucket` | yes | integer 0–24, see the table below |
| `outcome` | yes | `ok`, `failed`, `uncertain` or `denied` |
| `host` | yes | object below |
| `provider_kind` | no | `anthropic`, `openai-compatible`, `openai-responses`, `self-hosted` or `unknown` |
| `model_family` | no | `^[a-z0-9._-]{1,64}$` |
| `tool` | no | `^[a-z0-9_]{1,64}$`; a bundled tool name |
| `image_id` | no | 12 lowercase hex; guest image identity |
| `phases` | no | object below |

Unknown event fields are refused, in the event and in every nested object.

### `host`

| Field | Rule |
|---|---|
| `arch` | `aarch64` or `x86_64` |
| `vcpus_bucket` | integer 1–6 |
| `mem_mib_bucket` | integer 1–8 |

`vcpus_bucket` and `mem_mib_bucket` are size classes; the exact machine size is
not exported.

### `phases`

Optional bounded durations for a start operation. Each is an integer 0–24 in
the same bucket scale: `appliance`, `spawn`, `boot`, `ssh_ready`.

## Duration buckets

Bucket `n` covers the interval below; the last is open-ended.

| Bucket | Upper bound (ms) | Bucket | Upper bound (ms) |
|---:|---:|---:|---:|
| 0 | 1 | 13 | 15000 |
| 1 | 2 | 14 | 20000 |
| 2 | 5 | 15 | 30000 |
| 3 | 10 | 16 | 45000 |
| 4 | 20 | 17 | 60000 |
| 5 | 50 | 18 | 90000 |
| 6 | 100 | 19 | 120000 |
| 7 | 200 | 20 | 180000 |
| 8 | 500 | 21 | 240000 |
| 9 | 1000 | 22 | 300000 |
| 10 | 2000 | 23 | 600000 |
| 11 | 5000 | 24 | no upper bound |
| 12 | 10000 | | |

## Forbidden keys

The schema carries the authoritative list in `x-forbidden-keys`; the checker
refuses any object containing one of these names at any depth:

`prompt`, `prompts`, `message`, `messages`, `text`, `content`, `body`,
`arguments`, `args`, `result`, `results`, `output`, `stdout`, `stderr`, `path`,
`paths`, `workdir`, `file`, `files`, `email`, `user`, `users`, `team_name`,
`thread_id`, `message_id`, `ip`, `address`, `wallet`, `key`, `secret`, `token`,
`url`, `hostname`, `machine_name`, `tool_input`, `tool_output`.

Adding a field to either list is a policy change: update the plan, the policy
page, the schema and the fixtures together.

## Example

```json
{
  "schema_version": 1,
  "generated_day": "2026-11-02",
  "tenant_pseudonym": "5f0c2a9b7d1e4c8a9f3b6d2e1a0c4b8d",
  "hearth_version": "0.1.0",
  "commit": "66e8730e5942",
  "events": [
    {
      "operation": "cold_start",
      "duration_bucket": 14,
      "outcome": "ok",
      "host": {"arch": "aarch64", "vcpus_bucket": 2, "mem_mib_bucket": 2},
      "image_id": "0a1b2c3d4e5f",
      "phases": {"appliance": 12, "spawn": 6, "boot": 11, "ssh_ready": 14}
    },
    {
      "operation": "provider_call",
      "duration_bucket": 10,
      "outcome": "ok",
      "host": {"arch": "aarch64", "vcpus_bucket": 2, "mem_mib_bucket": 2},
      "provider_kind": "openai-compatible",
      "model_family": "qwen2.5",
      "tool": "bash"
    }
  ]
}
```
