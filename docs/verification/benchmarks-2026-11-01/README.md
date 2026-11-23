# Team benchmarks — the customer's own numbers

2026-11-01. Source: `slice-2/control-plane` at `66e8730` plus the uncommitted
working tree (two sessions). This slice adds the first output of the
[opt-in benchmarks plan](../../plans/opt-in-benchmarks.md): a team-scoped
aggregate view of tool and model latency, outcomes and approvals. No export,
no consent, no vendor endpoint.

## What was added

- `GET /api/v1/teams/{team}/benchmarks?days=N` (1–90, default 7), authorized by
  `ViewTeam`; a non-member receives no data (`tests/benchmarks.rs`).
- Aggregates from `thread_tool_calls` (tool, state counts, approval decisions,
  median/p95 of `finished_at - started_at`) and `model_calls` (model, outcome,
  tokens, recorded cost, median/p95). Only finished calls contribute a
  duration; unfinished or denied calls contribute counts only.
- Console page `/benchmarks` with a team and period selector, summary metrics,
  a tool table and a model table; nav entry beside Usage. Aggregates only: no
  prompts, arguments or results are read or shown.
- Control: `service/usage.rs` `benchmarks`, route and handler in `http.rs`.
- Tests: `crates/hearth-control/tests/benchmarks.rs`,
  `web/console/tests/benchmarks.test.tsx`.

## Executed checks

Platform: `hearthtest` VM, Ubuntu 26.04 LTS, kernel `7.0.0-38-generic`,
aarch64, 4 vCPU, nested KVM; PostgreSQL 18.6. Copy at `~/hearth-verify`,
target `~/hearth-verify-target`.

| Check | Result |
|---|---|
| `cargo test -j1 --locked -p hearth-control --test benchmarks` | **3 passed, 0 failed** (11.25 s): per-tool/model median and p95, approval/denial counts, non-member refusal |
| `npx vitest run tests/benchmarks.test.tsx` | **3 passed** (MA): renders timings, outcomes and cost; empty window; refusal shows no totals |
| `npx tsc --noEmit` (console) | **0 errors** |
| `cargo clippy -j1 --locked -p hearth-control --all-targets -- -D warnings` | **Finished**, no warnings or errors (3m18s) |

The latency assertions are exact within 0.5 ms: five 10/20/30/40/50 ms tool
calls give median 30 and p95 48; two 1 s/2 s model calls give 1500 and 1950.

## Limits

- Fixture-sized data only: correctness of the SQL aggregations, not a real
  fleet's volume or index behaviour.
- No browser E2E for the new page; the page is covered by jsdom and typecheck.
- Team-wide aggregates only; there is deliberately no per-person breakdown.
- Approval counts mean "decided and not denied" for approved; the source is the
  tool-call row's `decided_at`/`state`.
- No commit, deployment or live database change. The endpoint exists in the
  working tree only.
