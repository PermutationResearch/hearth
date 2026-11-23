import { useId, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Activity, ArrowUpRight, CalendarDays, Gauge, RefreshCw } from "lucide-react";
import { Link, useSearchParams } from "react-router";
import { api } from "../api";
import { CiJobs } from "./CiJobs";
import { ConsolePage } from "../components/ConsolePage";
import { UsageActivity } from "../components/UsageActivity";
import { ErrorNote } from "../components/ErrorNote";
import { useMe } from "../queries";
import { isTeamAdmin } from "../roles";
import { usageCoverage, usageTotals, type UsageSnapshot } from "../telemetry";

const dollars = new Intl.NumberFormat(undefined, { style: "currency", currency: "USD", minimumFractionDigits: 2, maximumFractionDigits: 6 });
const tokens = (n: number | null) => n === null ? "Not reported" : n.toLocaleString();
const purposeLabel = (purpose: string) => purpose === "compress" ? "Memory compression" : purpose === "gateway" ? "Native gateway" : "Turn";

export function UsagePage() {
  const me = useMe();
  const scopeId = useId();
  const calls = useRef<HTMLDetailsElement>(null);
  const [failuresOnly, setFailuresOnly] = useState(false);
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
  const coverage = data ? usageCoverage(data.groups) : null;
  const reviewFailures = () => {
    if (!calls.current) return;
    setFailuresOnly(true);
    calls.current.open = true;
    calls.current.querySelector("summary")?.focus();
    calls.current.scrollIntoView?.({ behavior: "smooth", block: "start" });
  };

  return <ConsolePage title="Usage" description="A closer look at your agents’ activity and cost." icon={Gauge}
    actions={<button type="button" className="secondary console-refresh" disabled={usage.isFetching || !me.data} onClick={() => { void usage.refetch(); }}><RefreshCw size={14} aria-hidden="true" />{usage.isFetching ? "Refreshing…" : "Refresh"}</button>}>
    <div className="console-toolbar usage-filters">
      <div className="console-filter-group"><label>Team <select value={team} onChange={e => set("team", e.target.value)}><option value="">All my usage</option>{me.data?.teams.map(t => <option key={t.slug} value={t.slug}>{t.name}</option>)}</select></label>
      <div className="usage-scope" role="radiogroup" aria-label="Scope" aria-describedby={!allowedTeam && team ? `${scopeId}-help` : undefined}>
        <span aria-hidden="true">Scope</span><div className="usage-scope-options">
          <label><input type="radio" name={scopeId} value="me" checked={scope === "me"} onChange={() => set("scope", "me")} />My calls</label>
          <label><input type="radio" name={scopeId} value="team" checked={scope === "team"} disabled={!allowedTeam} onChange={() => set("scope", "team")} />Whole team</label>
        </div>
      </div></div>
      <label className="usage-period"><CalendarDays size={14} aria-hidden="true" /><span className="visually-hidden">Period</span><select value={days} onChange={e => set("days", e.target.value)}><option value="7">Last 7 days</option><option value="30">Last 30 days</option><option value="365">Last year</option></select></label>
    </div>
    {!allowedTeam && team && me.data && <p id={`${scopeId}-help`} className="usage-scope-help">Whole-team usage requires a team admin or owner.</p>}
    {usage.isPending && <div className="console-skeleton" role="status" aria-label="Loading usage"><span>Loading usage…</span><i /><i /><i /></div>}
    {usage.error && <ErrorNote error={usage.error} what="usage; no totals are being presented as current" />}
    {data && totals && coverage && <>
      <dl className="usage-metrics" role="group" aria-label="Usage summary">
        <div className="usage-cost"><dt>Known cost subtotal <span>USD</span></dt><dd>{totals.costUnknown === totals.requests && totals.requests > 0 ? "Not priced" : dollars.format(totals.knownCost / 1_000_000)}</dd><p>{totals.costUnknown === totals.requests && totals.requests > 0 ? "No per-call dollar amount recorded" : "From recorded, priced calls"}</p></div>
        <div><dt>Requests</dt><dd>{totals.requests.toLocaleString()}</dd><p>{data.scope === "team" ? "Whole team" : "Your calls"}</p></div>
        <div><dt>Token reports</dt><dd>{coverage.measured.toLocaleString()} / {totals.requests.toLocaleString()}</dd><p>Input and output measured</p></div>
        <div><dt>Failed attempts</dt><dd>{coverage.failed === null ? "Not reported" : coverage.failed.toLocaleString()}</dd><p>Provider errors or cancellations</p></div>
      </dl>
      <div className="console-snapshot" role="status"><span className="console-status-dot" aria-hidden="true" /><span>{usage.isFetching ? "Showing the previous snapshot while refreshing. " : ""}Updated {new Date(data.as_of_unix * 1000).toLocaleString()}</span><span>Since {new Date(data.since_unix * 1000).toLocaleDateString()}</span></div>
      <section className="usage-coverage" aria-label="Accounting coverage">
        {coverage.missingFailed !== null && coverage.missingFailed > 0 && <p>{coverage.missingFailed} failed {coverage.missingFailed === 1 ? "attempt did" : "attempts did"} not report token counts. Recorded tokens cover {coverage.measured} of {totals.requests} requests. <button type="button" className="console-text-link" onClick={reviewFailures}>Review failed attempts</button></p>}
        {totals.usageUnknown > (coverage.missingFailed ?? 0) && <p className="console-notice">{totals.usageUnknown - (coverage.missingFailed ?? 0)} other {totals.usageUnknown - (coverage.missingFailed ?? 0) === 1 ? "request has" : "requests have"} no complete token report. Totals include reported tokens only.</p>}
        {coverage.unpricedMeasured !== null && coverage.unpricedMeasured > 0 && <p>{coverage.unpricedMeasured} measured {coverage.unpricedMeasured === 1 ? "call has" : "calls have"} no recorded price. No dollar charge is inferred.</p>}
        {totals.costUnknown > 0 && <details className="console-inline-details usage-price-info"><summary>Why no dollar amount?</summary><p>Hearth records per-call cost only when a token price or verified charge is available. ChatGPT plan allowances and subscription fees are separate; this page is not a provider invoice. Changing configured prices does not reprice historical calls.</p>{coverage.unpricedMeasured === null && <p>{totals.costUnknown} attempts have no verified cost in this snapshot.</p>}</details>}
        {totals.costUnknown > 0 && totals.costUnknown < totals.requests && <p>{totals.requests - totals.costUnknown} of {totals.requests} requests have a recorded cost; the subtotal excludes the rest.</p>}
        {totals.unsettled > 0 && <p className="console-notice">{totals.unsettled} unsettled or abandoned {totals.unsettled === 1 ? "attempt has" : "attempts have"} no final outcome yet.</p>}
      </section>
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
          <tbody>{data.groups.map(g => <tr key={`${g.day}-${g.model}-${g.purpose}`}><td>{g.day}</td><td>{g.model}</td><td>{purposeLabel(g.purpose)}</td><td>{g.requests}</td><td>{tokens(g.input_tokens)}</td><td>{tokens(g.output_tokens)}</td><td>{tokens(g.cache_read_tokens)}</td><td>{tokens(g.cache_write_tokens)}</td><td>{g.known_cost_micros === null ? "Not priced" : dollars.format(g.known_cost_micros / 1_000_000)}{g.cost_unknown > 0 ? ` · ${g.requests - g.cost_unknown}/${g.requests} priced` : ""}</td></tr>)}</tbody>
        </table></div></details>}
      {(data.calls.length > 0 || before || data.next_before !== null) && <details ref={calls} className="console-ledger"><summary>Call details · newest first</summary>
        <label className="usage-call-filter"><input type="checkbox" checked={failuresOnly} onChange={e => setFailuresOnly(e.target.checked)} />Failed attempts only (this page)</label>
        {failuresOnly && !data.calls.some(c => c.outcome === "error" || c.outcome === "cancelled") && <p className="small dim">No failed attempts on this page. Browse older calls below.</p>}
        <ol className="usage-calls">{data.calls.filter(c => !failuresOnly || c.outcome === "error" || c.outcome === "cancelled").map(c => <li key={c.id}><Link to={`/threads/${encodeURIComponent(c.thread)}`}>Call {c.id} · {c.model}</Link> · {purposeLabel(c.purpose)} · {c.outcome ?? "Pending / uncertain"}<p className="small dim">{new Date(c.started_at_unix * 1000).toLocaleString()} · Input {tokens(c.input_tokens)} · Output {tokens(c.output_tokens)} · Cache read {tokens(c.cache_read_tokens)} · Cache write {tokens(c.cache_write_tokens)} · {c.cost_micros === null ? "Cost not recorded" : dollars.format(c.cost_micros / 1_000_000)}</p>{c.failure_reason && <p className="usage-failure"><span>{failureLabel(c.failure_reason)}</span>{c.failure_reason === "plan_limit" && <> · <a href="https://chatgpt.com/settings/usage" target="_blank" rel="noreferrer">Manage ChatGPT usage</a></>}</p>}</li>)}</ol>
        <div className="actions">{before && <button type="button" className="secondary" onClick={() => set("before", "")}>Newest calls</button>}{data.next_before !== null && <button type="button" className="secondary" onClick={() => set("before", String(data.next_before))}>Older calls</button>}</div>
      </details>}
      <details className="console-inline-details usage-method"><summary>How usage is counted</summary><p>{data.cost_basis}</p><p>Accounted calls and budgets, excluding current context occupancy and subscription quotas. Provider quotas/reset times and team-wide budgets are not reported.</p></details>
    </>}
  {allowedTeam && <CiJobs team={team} />}
  </ConsolePage>;
}

function failureLabel(reason: NonNullable<UsageSnapshot["calls"][number]["failure_reason"]>) {
  switch (reason) {
    case "plan_limit": return "Provider plan usage limit reached";
    case "invalid_response": return "Provider response could not be read";
    case "invalid_stream": return "Provider response stream failed";
    case "cancelled": return "Request cancelled";
    case "provider_error": return "Provider request failed";
  }
}
