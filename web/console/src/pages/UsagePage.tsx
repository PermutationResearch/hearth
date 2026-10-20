import { useQuery } from "@tanstack/react-query";
import { Link, useSearchParams } from "react-router";
import { api } from "../api";
import { ErrorNote } from "../components/ErrorNote";
import { useMe } from "../queries";
import { isTeamAdmin } from "../roles";
import { usageTotals, type UsageSnapshot } from "../telemetry";

const dollars = new Intl.NumberFormat(undefined, { style: "currency", currency: "USD", minimumFractionDigits: 2, maximumFractionDigits: 6 });
const tokens = (n: number | null) => n === null ? "Unknown" : n.toLocaleString();
const purposeLabel = (purpose: string) => purpose === "compress" ? "Memory compression" : purpose === "gateway" ? "Native gateway" : "Turn";

export function UsagePage() {
  const me = useMe();
  const [params, setParams] = useSearchParams();
  const team = params.get("team") ?? "";
  const scope = params.get("scope") === "team" ? "team" : "me";
  const days = params.get("days") ?? "30";
  const before = params.get("before");
  const allowedTeam = !!team && isTeamAdmin(me.data?.teams.find(t => t.slug === team)?.role);
  const query = new URLSearchParams({ scope, days });
  if (team) query.set("team", team);
  if (before) query.set("before", before);
  const usage = useQuery({ queryKey: ["usage", me.data?.user.id, team, scope, days, before],
    queryFn: () => api.get<UsageSnapshot>(`/api/v1/usage?${query}`), enabled: !!me.data, retry: false });
  const set = (key: string, value: string) => setParams(q => {
    if (value) q.set(key, value); else q.delete(key);
    if (key !== "before") q.delete("before");
    if (key === "team") q.set("scope", "me");
    return q;
  });
  const data = !usage.error ? usage.data : undefined;
  const totals = data ? usageTotals(data.groups) : null;
  return <div className="page usage-page">
    <header className="page-head"><h1>Usage</h1><button type="button" className="secondary" disabled={usage.isFetching || !me.data} onClick={() => { void usage.refetch(); }}>{usage.isFetching ? "Refreshing…" : "Refresh"}</button></header>
    <p className="dim">Accounted calls and budgets—not current context occupancy or subscription quotas.</p>
    <div className="usage-filters">
      <label>Team <select value={team} onChange={e => set("team", e.target.value)}><option value="">All my usage</option>{me.data?.teams.map(t => <option key={t.slug} value={t.slug}>{t.name}</option>)}</select></label>
      <label>Scope <select value={scope} onChange={e => set("scope", e.target.value)}><option value="me">My calls</option><option value="team" disabled={!allowedTeam}>Whole team · admins only</option></select></label>
      <label>Period <select value={days} onChange={e => set("days", e.target.value)}><option value="7">Last 7 days</option><option value="30">Last 30 days</option><option value="365">Last year</option></select></label>
    </div>
    {usage.isPending && <p role="status">Loading usage…</p>}
    {usage.error && <ErrorNote error={usage.error} what="usage; no totals are being presented as current" />}
    {data && totals && <>
      <p className="small dim" role="status">{usage.isFetching ? "Showing the previous snapshot while refreshing. " : ""}Updated {new Date(data.as_of_unix * 1000).toLocaleString()} · since {new Date(data.since_unix * 1000).toLocaleString()} · {data.scope === "team" ? "whole team" : "your calls only"}.</p>
      <dl className="usage-overview">
        <div><dt>Requests</dt><dd>{totals.requests.toLocaleString()}</dd></div>
        <div><dt>Known cost subtotal</dt><dd>{totals.costUnknown === totals.requests && totals.requests > 0 ? "Unknown" : dollars.format(totals.knownCost / 1_000_000)}</dd></div>
        <div><dt>Calls with unknown cost</dt><dd>{totals.costUnknown.toLocaleString()}</dd></div>
        <div><dt>Unsettled / abandoned</dt><dd>{totals.unsettled.toLocaleString()}</dd></div>
      </dl>
      {totals.usageUnknown > 0 && <p className="warn">{totals.usageUnknown} calls have incomplete token measurements. Subtotals are not complete usage.</p>}
      <p className="small dim">{data.cost_basis} Provider quotas/reset times and team-wide budgets are not reported.</p>
      <details open><summary>Activity and models</summary>
        {!data.groups.length ? <p>No calls recorded in this scope and period.</p> : <div className="usage-table" tabIndex={0} role="region" aria-label="Usage activity">
          <table><caption>One ledger attempt counted once; cache counts are not additional requests</caption><thead><tr><th scope="col">Day · UTC</th><th scope="col">Model</th><th scope="col">Purpose</th><th scope="col">Calls</th><th scope="col">Input</th><th scope="col">Output</th><th scope="col">Cache read</th><th scope="col">Cache write</th><th scope="col">Known cost</th></tr></thead>
            <tbody>{data.groups.map(g => <tr key={`${g.day}-${g.model}-${g.purpose}`}><td>{g.day}</td><td>{g.model}</td><td>{purposeLabel(g.purpose)}</td><td>{g.requests}</td><td>{tokens(g.input_tokens)}</td><td>{tokens(g.output_tokens)}</td><td>{tokens(g.cache_read_tokens)}</td><td>{tokens(g.cache_write_tokens)}</td><td>{g.known_cost_micros === null ? "Unknown" : dollars.format(g.known_cost_micros / 1_000_000)}{g.cost_unknown > 0 ? ` · ${g.cost_unknown} unknown` : ""}</td></tr>)}</tbody>
          </table>
        </div>}
      </details>
      <details><summary>Call details · newest first</summary>
        <ol className="usage-calls">{data.calls.map(c => <li key={c.id}>
          <Link to={`/threads/${encodeURIComponent(c.thread)}`}>Call {c.id} · {c.model}</Link> · {purposeLabel(c.purpose)} · {c.outcome ?? "Pending / uncertain"}
          <p className="small dim">{new Date(c.started_at_unix * 1000).toLocaleString()} · Input {tokens(c.input_tokens)} · Output {tokens(c.output_tokens)} · Cache read {tokens(c.cache_read_tokens)} · Cache write {tokens(c.cache_write_tokens)} · {c.cost_micros === null ? "Cost unknown" : dollars.format(c.cost_micros / 1_000_000)}</p>
        </li>)}</ol>
        <div className="actions">{before && <button type="button" className="secondary" onClick={() => set("before", "")}>Newest calls</button>}{data.next_before !== null && <button type="button" className="secondary" onClick={() => set("before", String(data.next_before))}>Older calls</button>}</div>
      </details>
      <section aria-labelledby="usage-budgets"><h2 id="usage-budgets">Thread token budgets</h2>
        <p className="small dim">Lifetime counters, not limited to the selected period. A parent's usage includes its subagents; these budgets must not be summed.</p>
        {!data.budgets.length && <p>No configured thread token budgets in this scope.</p>}
        <ul>{data.budgets.map(b => <li key={b.thread}><Link to={`/threads/${encodeURIComponent(b.thread)}`}>{b.title}</Link> · {b.used.toLocaleString()} used of {b.limit.toLocaleString()} · {Math.max(0, b.limit - b.used).toLocaleString()} remaining{b.used > b.limit ? ` · ${(b.used - b.limit).toLocaleString()} over budget` : ""}</li>)}</ul>
        {data.budgets_truncated && <p className="warn">Showing the 100 most recently updated budgets, not the full set.</p>}
      </section>
    </>}
  </div>;
}
