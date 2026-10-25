import { useQuery } from "@tanstack/react-query";
import { Activity, ArrowUpRight, CalendarDays, Gauge, RefreshCw } from "lucide-react";
import { Link, useSearchParams } from "react-router";
import { api } from "../api";
import { ConsolePage } from "../components/ConsolePage";
import { UsageActivity } from "../components/UsageActivity";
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
  return <ConsolePage title="Usage" description="A closer look at your agents’ activity and cost." icon={Gauge}
    actions={<button type="button" className="secondary console-refresh" disabled={usage.isFetching || !me.data} onClick={() => { void usage.refetch(); }}><RefreshCw size={14} aria-hidden="true" />{usage.isFetching ? "Refreshing…" : "Refresh"}</button>}>
    <div className="console-toolbar usage-filters">
      <div className="console-filter-group"><label>Team <select value={team} onChange={e => set("team", e.target.value)}><option value="">All my usage</option>{me.data?.teams.map(t => <option key={t.slug} value={t.slug}>{t.name}</option>)}</select></label>
      <label>Scope <select value={scope} onChange={e => set("scope", e.target.value)}><option value="me">My calls</option><option value="team" disabled={!allowedTeam}>Whole team · admins only</option></select></label></div>
      <label className="usage-period"><CalendarDays size={14} aria-hidden="true" /><span className="visually-hidden">Period</span><select value={days} onChange={e => set("days", e.target.value)}><option value="7">Last 7 days</option><option value="30">Last 30 days</option><option value="365">Last year</option></select></label>
    </div>
    {usage.isPending && <div className="console-skeleton" role="status" aria-label="Loading usage"><span>Loading usage…</span><i /><i /><i /></div>}
    {usage.error && <ErrorNote error={usage.error} what="usage; no totals are being presented as current" />}
    {data && totals && <>
      <dl className="usage-metrics" role="group" aria-label="Usage summary">
        <div className="usage-cost"><dt>Known cost subtotal <span>USD</span></dt><dd>{totals.costUnknown === totals.requests && totals.requests > 0 ? "Unknown" : dollars.format(totals.knownCost / 1_000_000)}</dd><p>From recorded, priced calls</p></div>
        <div><dt>Requests</dt><dd>{totals.requests.toLocaleString()}</dd><p>{data.scope === "team" ? "Whole team" : "Your calls"}</p></div>
        <div><dt>Unknown cost</dt><dd>{totals.costUnknown.toLocaleString()}</dd><p>Calls without a price</p></div>
        <div><dt>Unsettled / abandoned</dt><dd>{totals.unsettled.toLocaleString()}</dd><p>Awaiting a final outcome</p></div>
      </dl>
      <div className="console-snapshot" role="status"><span className="console-status-dot" aria-hidden="true" /><span>{usage.isFetching ? "Showing the previous snapshot while refreshing. " : ""}Updated {new Date(data.as_of_unix * 1000).toLocaleString()}</span><span>Since {new Date(data.since_unix * 1000).toLocaleDateString()}</span></div>
      {totals.usageUnknown > 0 && <p className="console-notice">{totals.usageUnknown} calls have incomplete token measurements. Subtotals are not complete usage.</p>}
      {totals.costUnknown > 0 && <p className="console-notice">{totals.costUnknown} calls have no recorded price and are excluded from the known cost subtotal.</p>}
      <div className="usage-workspace">
        <section className="console-panel usage-activity" aria-labelledby="activity-title"><header className="console-section-head"><h2 id="activity-title"><Activity size={15} aria-hidden="true" />Activity</h2><span>{totals.requests.toLocaleString()} requests</span></header><UsageActivity groups={data.groups} /></section>
        <section className="console-panel usage-budgets" aria-labelledby="usage-budgets"><header className="console-section-head"><h2 id="usage-budgets">Thread token budgets</h2><span>Lifetime</span></header>
          {!data.budgets.length ? <div className="console-empty-small"><span className="usage-budget-symbol" aria-hidden="true"><i /><i /><i /></span><h3>No budgets set</h3><p>Set a token budget in a conversation to track its lifetime usage here.</p></div>
            : <ul className="usage-budget-list">{data.budgets.map(b => <li key={b.thread}><Link to={`/threads/${encodeURIComponent(b.thread)}`}>{b.title}<ArrowUpRight size={12} aria-hidden="true" /></Link><progress value={Math.min(b.used, b.limit)} max={Math.max(1, b.limit)} aria-label={`Token budget for ${b.title}`} /><p>{b.used.toLocaleString()} used of {b.limit.toLocaleString()} · {Math.max(0, b.limit - b.used).toLocaleString()} remaining{b.used > b.limit ? ` · ${(b.used - b.limit).toLocaleString()} over budget` : ""}</p></li>)}</ul>}
          {data.budgets_truncated && <p className="warn small">Showing the 100 most recently updated budgets, not the full set.</p>}
          <details className="console-inline-details"><summary>About these budgets</summary><p>Lifetime counters, not limited to the selected period. A parent's usage includes its subagents; these budgets must not be summed.</p></details>
        </section>
      </div>
      {data.groups.length > 0 && <details className="console-ledger" open><summary>Activity and models <span>{data.groups.length} groups</span></summary><div className="usage-table" tabIndex={0} role="region" aria-label="Usage activity">
        <table><caption>One ledger attempt counted once; cache counts are not additional requests</caption><thead><tr><th scope="col">Day · UTC</th><th scope="col">Model</th><th scope="col">Purpose</th><th scope="col">Calls</th><th scope="col">Input</th><th scope="col">Output</th><th scope="col">Cache read</th><th scope="col">Cache write</th><th scope="col">Known cost</th></tr></thead>
          <tbody>{data.groups.map(g => <tr key={`${g.day}-${g.model}-${g.purpose}`}><td>{g.day}</td><td>{g.model}</td><td>{purposeLabel(g.purpose)}</td><td>{g.requests}</td><td>{tokens(g.input_tokens)}</td><td>{tokens(g.output_tokens)}</td><td>{tokens(g.cache_read_tokens)}</td><td>{tokens(g.cache_write_tokens)}</td><td>{g.known_cost_micros === null ? "Unknown" : dollars.format(g.known_cost_micros / 1_000_000)}{g.cost_unknown > 0 ? ` · ${g.cost_unknown} unknown` : ""}</td></tr>)}</tbody>
        </table></div></details>}
      {(data.calls.length > 0 || before || data.next_before !== null) && <details className="console-ledger"><summary>Call details · newest first</summary>
        <ol className="usage-calls">{data.calls.map(c => <li key={c.id}><Link to={`/threads/${encodeURIComponent(c.thread)}`}>Call {c.id} · {c.model}</Link> · {purposeLabel(c.purpose)} · {c.outcome ?? "Pending / uncertain"}<p className="small dim">{new Date(c.started_at_unix * 1000).toLocaleString()} · Input {tokens(c.input_tokens)} · Output {tokens(c.output_tokens)} · Cache read {tokens(c.cache_read_tokens)} · Cache write {tokens(c.cache_write_tokens)} · {c.cost_micros === null ? "Cost unknown" : dollars.format(c.cost_micros / 1_000_000)}</p></li>)}</ol>
        <div className="actions">{before && <button type="button" className="secondary" onClick={() => set("before", "")}>Newest calls</button>}{data.next_before !== null && <button type="button" className="secondary" onClick={() => set("before", String(data.next_before))}>Older calls</button>}</div>
      </details>}
      <details className="console-inline-details usage-method"><summary>How usage is counted</summary><p>{data.cost_basis}</p><p>Accounted calls and budgets, excluding current context occupancy and subscription quotas. Provider quotas/reset times and team-wide budgets are not reported.</p></details>
    </>}
  </ConsolePage>;
}
