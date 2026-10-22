# Monitoring and alerts

What the control plane exposes for monitoring, and alert rules over it
(`deploy/monitoring/hearth-alerts.yml`). The rules follow the Prometheus
alerting-rule format, but have not been loaded into a Prometheus, so check
them first with `promtool check rules deploy/monitoring/hearth-alerts.yml`.
The thresholds are starting points, not measured values.

These are counts across the installation. Where one request or one agent run
spent its time, and what queries it made, is in traces, exported over OTLP when
configured ([tracing](tracing.md)).

## Endpoints

- **`/healthz`:** the process answers. It touches nothing else.
- **`/readyz`:** the database answers and its schema is the one this binary
  expects. It is 503 otherwise, including on an older instance once a newer
  one has migrated ([upgrading](upgrade-and-rollback.md)).
- **`/metrics`:** Prometheus text, served only when a metrics token is
  configured, and only to `Authorization: Bearer <token>`. Without a token
  it is 404, and with a wrong token 401. It names no person, team or
  machine.

| Metric | Gauge of |
|---|---|
| `hearth_control_instances` | control-plane instances that refreshed within the last minute |
| `hearth_threads{state}` | threads by state |
| `hearth_machines{state}` | machines by state |
| `hearth_thread_leases_expired` | running threads whose lease expired, not yet picked up by recovery |
| `hearth_tool_calls_waiting_approval` | tool calls waiting for a person's decision |
| `hearth_oldest_waiting_approval_seconds` | age of the oldest of those |
| `hearth_model_calls_open` | model calls started and not finished |
| `hearth_model_calls{outcome}` | model calls by outcome since the database was created |
| `hearth_redaction_runs{state}` | historical redaction runs by state ([plan](../plans/historical-redaction.md)) |
| `hearth_redaction_threads_waiting` | threads a redaction run left for later because they were busy, not yet swept |
| `hearth_schema_version` | the applied database schema version |

Every value is read from PostgreSQL when scraped, so any instance gives the
same answer. Scrape one of them.

## Scraping

Prometheus's `scrape_config` passes the token in its `authorization` block.
Use `credentials_file`, so that the token is not in the configuration:

```yaml
scrape_configs:
  - job_name: hearth-control
    metrics_path: /metrics
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/hearth-metrics-token
    static_configs:
      - targets: ["control.example.internal:8443"]
    scheme: https
```

The token file holds the same value as the control plane's metrics token.
Readiness is best watched with a blackbox probe of `/readyz`, which is not
part of these rules.

## The alerts

| Alert | Fires when | For |
|---|---|---|
| `HearthControlDown` | the scrape fails (`up == 0`) | 5m |
| `HearthMetricsMissing` | no `hearth_schema_version` series at all (`absent`) | 10m |
| `HearthNoLiveInstance` | no instance refreshed in the last minute | 2m |
| `HearthLeasesNotRecovered` | a running thread's lease expired and recovery has not picked it up | 10m |
| `HearthApprovalWaitingLong` | a tool call has waited over 4 hours for a decision | 0 |
| `HearthModelCallsStuck` | over 20 model calls open | 15m |
| `HearthModelCallErrors` | model call errors rose by more than 20 in 15 minutes | 0 |
| `HearthSchemaChanged` | the schema version changed in the last hour (informational) | 0 |

The last fires after every upgrade. It is there so that a migration nobody
planned is seen.

## Not covered

- **Hosts are not watched.** Nothing here watches a host, ZFS pool space,
  backups or replication; their timers log to the journal
  ([recovery](recovery.md)).
- **No per-team view.** `/metrics` names no team, machine or person, by
  design.
- **Not loaded.** The rules have not run in a Prometheus here, and the
  thresholds are not tuned from real traffic.
