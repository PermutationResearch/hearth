import { useId } from "react";
import { useQuery } from "@tanstack/react-query";
import { Gauge } from "lucide-react";
import { useSearchParams } from "react-router";
import { api } from "../api";
import { ConsolePage } from "../components/ConsolePage";
import { ErrorNote } from "../components/ErrorNote";
import { useMe } from "../queries";

type ToolRow = {
  tool: string;
  calls: number;
  ok: number;
  failed: number;
  uncertain: number;
  denied: number;
  pending: number;
  approved: number;
  p50_ms: number | null;
  p95_ms: number | null;
};

type ModelRow = {
  model: string;
  calls: number;
  ok: number;
  errors: number;
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  cost_micros: number;
  p50_ms: number | null;
  p95_ms: number | null;
  /** Present once model_calls records them (migration 0085). */
  p99_ms?: number | null;
  first_delta_p50_ms?: number | null;
  first_delta_p95_ms?: number | null;
};

type Snapshot = {
  window_days: number;
  tools: ToolRow[];
  models: ModelRow[];
  tool_totals: {
    calls: number;
    denied: number;
    approved: number;
    pending: number;
    p50_ms: number | null;
    p95_ms: number | null;
  };
  model_totals: {
    calls: number;
    cost_micros: number;
    p50_ms: number | null;
    p95_ms: number | null;
    p99_ms?: number | null;
    first_delta_p50_ms?: number | null;
    first_delta_p95_ms?: number | null;
  };
};

const ms = (value: number | null) =>
  value === null ? "—" : value < 1000 ? `${Math.round(value)} ms` : `${(value / 1000).toFixed(1)} s`;
const dollars = (micros: number) => `$${(micros / 1_000_000).toFixed(4)}`;

export function BenchmarksPage() {
  const me = useMe();
  const [params, setParams] = useSearchParams();
  const scopeId = useId();
  const teams = me.data?.teams ?? [];
  const team = params.get("team") ?? teams[0]?.slug ?? "";
  const days = params.get("days") ?? "7";
  const query = useQuery({
    queryKey: ["benchmarks", team, days],
    queryFn: () =>
      api.get<Snapshot>(
        `/api/v1/teams/${encodeURIComponent(team)}/benchmarks?days=${encodeURIComponent(days)}`,
      ),
    enabled: !!team,
    retry: false,
  });
  const set = (key: string, value: string) =>
    setParams((current) => {
      if (value) current.set(key, value);
      else current.delete(key);
      return current;
    });
  const data = query.error ? undefined : query.data;

  return (
    <ConsolePage
      title="Benchmarks"
      description="How fast and reliable your team's agents are, from recorded calls."
      icon={Gauge}
    >
      <div className="console-toolbar usage-filters">
        <label>
          Team
          <select value={team} onChange={(e) => set("team", e.target.value)} aria-describedby={`${scopeId}-help`}>
            {teams.length === 0 && <option value="">No teams</option>}
            {teams.map((t) => (
              <option key={t.slug} value={t.slug}>
                {t.name}
              </option>
            ))}
          </select>
        </label>
        <label>
          <Gauge size={14} aria-hidden="true" />
          <span className="visually-hidden">Period</span>
          <select value={days} onChange={(e) => set("days", e.target.value)}>
            <option value="7">Last 7 days</option>
            <option value="30">Last 30 days</option>
            <option value="90">Last 90 days</option>
          </select>
        </label>
      </div>
      <p id={`${scopeId}-help`} className="usage-scope-help">
        Aggregates only: tool and model timings, outcomes and approval counts. No prompts, arguments or results.
      </p>

      {!team && <p className="console-notice">Join a team to see its benchmarks.</p>}
      {team && query.isPending && (
        <div className="console-skeleton" role="status" aria-label="Loading benchmarks">
          <span>Loading benchmarks…</span>
          <i />
          <i />
          <i />
        </div>
      )}
      {query.error && <ErrorNote error={query.error} what="benchmarks" />}
      {data && (
        <>
          <dl className="usage-metrics" role="group" aria-label="Benchmark summary">
            <div>
              <dt>Tool calls</dt>
              <dd>{data.tool_totals.calls.toLocaleString()}</dd>
              <p>{ms(data.tool_totals.p50_ms)} median · {ms(data.tool_totals.p95_ms)} p95</p>
            </div>
            <div>
              <dt>Model calls</dt>
              <dd>{data.model_totals.calls.toLocaleString()}</dd>
              <p>
                {ms(data.model_totals.p50_ms)} median · {ms(data.model_totals.p95_ms)} p95 ·{" "}
                {ms(data.model_totals.p99_ms ?? null)} p99 · first token{" "}
                {ms(data.model_totals.first_delta_p50_ms ?? null)} median
              </p>
            </div>
            <div>
              <dt>Approvals</dt>
              <dd>{data.tool_totals.approved.toLocaleString()}</dd>
              <p>{data.tool_totals.denied} denied · {data.tool_totals.pending} pending</p>
            </div>
            <div>
              <dt>Recorded model cost</dt>
              <dd>{dollars(data.model_totals.cost_micros)}</dd>
              <p>From priced calls only</p>
            </div>
          </dl>

          <details className="console-ledger" open>
            <summary>
              Tool latency <span>{data.tools.length} tools</span>
            </summary>
            {data.tools.length === 0 ? (
              <p className="console-notice">No tool calls in this window.</p>
            ) : (
              <div className="usage-table" tabIndex={0} role="region" aria-label="Tool benchmarks">
                <table>
                  <thead>
                    <tr>
                      <th scope="col">Tool</th>
                      <th scope="col">Calls</th>
                      <th scope="col">OK</th>
                      <th scope="col">Failed</th>
                      <th scope="col">Uncertain</th>
                      <th scope="col">Denied</th>
                      <th scope="col">Median</th>
                      <th scope="col">p95</th>
                    </tr>
                  </thead>
                  <tbody>
                    {data.tools.map((row) => (
                      <tr key={row.tool}>
                        <td>{row.tool}</td>
                        <td>{row.calls.toLocaleString()}</td>
                        <td>{row.ok.toLocaleString()}</td>
                        <td>{row.failed.toLocaleString()}</td>
                        <td>{row.uncertain.toLocaleString()}</td>
                        <td>{row.denied.toLocaleString()}</td>
                        <td>{ms(row.p50_ms)}</td>
                        <td>{ms(row.p95_ms)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </details>

          <details className="console-ledger" open>
            <summary>
              Model latency <span>{data.models.length} models</span>
            </summary>
            {data.models.length === 0 ? (
              <p className="console-notice">No model calls in this window.</p>
            ) : (
              <div className="usage-table" tabIndex={0} role="region" aria-label="Model benchmarks">
                <table>
                  <thead>
                    <tr>
                      <th scope="col">Model</th>
                      <th scope="col">Calls</th>
                      <th scope="col">Errors</th>
                      <th scope="col">Tokens in / out</th>
                      <th scope="col">Cost</th>
                      <th scope="col">Median</th>
                      <th scope="col">p95</th>
                      <th scope="col">p99</th>
                      <th scope="col">First token</th>
                    </tr>
                  </thead>
                  <tbody>
                    {data.models.map((row) => (
                      <tr key={row.model}>
                        <td>{row.model}</td>
                        <td>{row.calls.toLocaleString()}</td>
                        <td>{row.errors.toLocaleString()}</td>
                        <td>
                          {row.input_tokens.toLocaleString()} / {row.output_tokens.toLocaleString()}
                        </td>
                        <td>{dollars(row.cost_micros)}</td>
                        <td>{ms(row.p50_ms)}</td>
                        <td>{ms(row.p95_ms)}</td>
                        <td>{ms(row.p99_ms ?? null)}</td>
                        <td>{ms(row.first_delta_p50_ms ?? null)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </details>
        </>
      )}
    </ConsolePage>
  );
}
