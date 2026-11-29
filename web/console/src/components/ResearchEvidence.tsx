/** Render the research server's reproduced, structured cards without running HTML. */
type Obj = Record<string, unknown>;
const obj = (value: unknown): Obj => value && typeof value === 'object' && !Array.isArray(value) ? value as Obj : {};
const arr = (value: unknown): unknown[] => Array.isArray(value) ? value : [];
const text = (value: unknown): string => typeof value === 'string' || typeof value === 'number' ? String(value) : '—';
const percent = (value: number) => new Intl.NumberFormat(undefined, { maximumFractionDigits: 3 }).format(value);
const link = (value: unknown): string | undefined => {
  try { const url = new URL(text(value)); return url.protocol === 'https:' ? url.href : undefined; } catch { return undefined; }
};

export function ResearchEvidence({ output }: { output: string }) {
  let result: Obj;
  try { result = obj(JSON.parse(output)); } catch { return null; }
  if (result.saved !== true || result.reproduced !== true) return <p className="research-sources" role="status">{result.saved !== true ? 'Research run was not saved.' : 'Saved evidence could not be reproduced.'} {arr(result.mismatches).map(text).join(', ')}</p>;
  const events = arr(result.evidence).map(obj);
  if (!events.length) return typeof result.evidence_error === 'string' ? <p className="research-sources">{result.evidence_error}</p> : null;
  const event = (kind: string) => obj(events.find(e => e.type === kind)?.data);
  const book = event('book'), macro = event('macro'), market = event('market');
  const visualEvent = obj(events.find(e => e.type === 'ui_spec'));
  const spec = obj(visualEvent.spec), root = obj(obj(obj(spec.elements).root).props), grid = obj(root.grid);
  const records = arr(grid.records).map(obj), columns = arr(grid.columns).map(obj).filter(column => column.key !== 'source');
  const citations = arr(obj(result.envelope).citations ?? result.citations).map(obj);
  const reasons = arr(obj(result.envelope).reasons ?? result.reasons);
  return <section className="research-evidence" aria-label="Reproduced research evidence">
    <div className="research-evidence-heading"><strong>Research evidence</strong><span>Recomputed from saved snapshots</span></div>
    {reasons.map((reason, i) => <p className="research-sources" key={i}>{text(reason)}</p>)}
    {records.length > 0 && <section className="research-card"><h4>{text(root.title)}</h4><div className="research-table-wrap"><table><thead><tr>{columns.map((c, i) => <th key={i}>{text(c.label)}</th>)}</tr></thead><tbody>{records.map((row, i) => <tr key={i}>{columns.map((c, j) => <td key={j}>{text(row[text(c.key)])}</td>)}</tr>)}</tbody></table></div><p>{text(root.assumptions)}</p></section>}
    {arr(book.bids).length > 0 && <section className="research-card"><h4>Backpack order book · {text(book.symbol)}</h4><div className="research-book"><div><b>Bids</b>{arr(book.bids).map((level, i) => <div key={i}>{arr(level).map(text).join(' · ')}</div>)}</div><div><b>Asks</b>{arr(book.asks).map((level, i) => <div key={i}>{arr(level).map(text).join(' · ')}</div>)}</div></div><p>{text(book.note)}</p></section>}
    {arr(macro.quotes).length > 0 && <section className="research-card"><h4>Macro board · Hyperliquid perpetuals</h4><div className="research-quotes">{arr(macro.quotes).map((raw, i) => { const q = obj(raw); return <div key={i}><span>{text(q.label)}</span><strong>{text(q.price)}</strong><small>{q.change_pct == null ? '—' : `${typeof q.change_pct === 'number' ? percent(q.change_pct) : text(q.change_pct)}%`}</small></div>; })}</div><p>{text(macro.note)}</p></section>}
    {arr(market.events).length > 0 && <section className="research-card"><h4>Polymarket · market-implied prices</h4>{arr(market.events).map((raw, i) => { const e = obj(raw); return <div key={i}><strong>{text(e.title)}</strong>{arr(e.markets).map((entry, j) => { const m = obj(entry); return <div className="research-market" key={j}><span>{text(m.question)}</span>{arr(m.outcomes).map((outcome, k) => { const o = obj(outcome); return <small className="research-probability" key={k}><span>{text(o.label)} · {typeof o.price === 'number' && Number.isFinite(o.price) ? `${percent(o.price * 100)}%` : '—'}</span>{typeof o.price === 'number' && o.price >= 0 && o.price <= 1 && <i aria-hidden="true" style={{width: `${o.price * 100}%`}} />}</small>; })}</div>; })}</div>; })}<p>{text(market.note)}</p></section>}
    {citations.length > 0 && <div className="research-sources">{citations.map((c, i) => { const href = link(c.source_url); return <div key={i}>{href ? <a href={href} target="_blank" rel="noreferrer">{text(c.role)}</a> : text(c.role)} · received {typeof c.observed_at_ms === 'number' ? new Date(c.observed_at_ms).toLocaleString() : 'time unavailable'} · {c.freshness === 'provider_reported' ? 'provider time reported' : 'provider freshness unknown'}{arr(c.errors).map((error, j) => <span key={j}> · {text(error)}</span>)}</div>; })}</div>}
  </section>;
}
