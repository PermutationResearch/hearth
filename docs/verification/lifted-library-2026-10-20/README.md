# L01–L03: optional lifted-library findings (2026-10-20)

Platform: aarch64 `fcnest`, release profile, through `scripts/lima-dev.sh`.
No production Hearth caller of these optional paths was established; they are
fixed so that enabling them later does not inherit the defects. Changes are
recorded in `crates/agent/PROVENANCE.md`.

| Finding | Fix | RED | GREEN |
|---|---|---|---|
| L01 lazy MCP drops tool filters | `LazyMcpHost` keeps each server's config and builds entries with `deferred_entries_for_page` | Mutant (unfiltered config): `discovery_keeps_the_servers_tool_filters` failed | passes |
| L02 lazy MCP keeps only the last page | Pages accumulate per server; commit at the last page; a failed discovery discards them | Mutant (replace instead of extend): `paginated_discovery_keeps_every_page` failed | passes, plus `a_failed_paginated_discovery_keeps_no_partial_page` |
| L03 detached results bypass the stop gate | Aborted/crashed detached tasks land as `Unknown` + `Unconfirmed` cleanup; `deliver_landed_results` journals, then stops with `ReconciliationRequired` before the model, leaving the landing unacknowledged | Original source: `a_cancelled_detached_call_lands_unresolved` and `stack::detach::a_landed_result_with_unknown_effects_stops_before_the_model` failed | `hearth-agent-transport` 46 + 51 pass; `hearth-agent-tools` (mcp) 37 pass |
