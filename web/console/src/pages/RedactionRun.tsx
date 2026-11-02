import { Link, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { NotReached, RunBadge, RunControls, RunProgress, redacted } from "../components/RedactionParts";
import { TableWrap } from "../components/TableWrap";
import { ago, timestamp } from "../format";
import { useRedactionRun } from "../queries";
import type { RedactionRunDetail } from "../types";

/** One run: what it found, the threads it left for later, its shards. */
export function RedactionRun() {
  const { id = "" } = useParams();
  const run = useRedactionRun(id);
  return (
    <>
      <div className="page-head">
        <div>
          <h1>Run of {run.data?.profile_name ?? "a profile"}</h1>
          <p className="sub">
            <Link to="/redaction">Redaction</Link> · <span className="mono">{id}</span>
          </p>
        </div>
      </div>
      {run.error && <ErrorNote error={run.error} what="the run" />}
      {run.isPending && <p role="status">Loading the run…</p>}
      {run.data && <Detail run={run.data} />}
    </>
  );
}

function when(unix: number | null) {
  return unix === null ? "Not yet" : <span title={timestamp(unix)}>{ago(unix)}</span>;
}

function Detail({ run }: { run: RedactionRunDetail }) {
  const findings = Object.entries(run.counts.findings ?? {}).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  const memoryOnly = Object.entries(run.counts.memory_only ?? {});
  const tables = Object.entries(run.counts.tables ?? {}).sort((a, b) => a[0].localeCompare(b[0]));
  return (
    <>
      <section className="card" aria-labelledby="state">
        <div className="card-head">
          <h2 id="state">State</h2>
          <RunBadge state={run.state} />
        </div>
        <RunProgress run={run} />
        <dl className="facts">
          <dt>Asked</dt>
          <dd>{when(run.created_at_unix)}</dd>
          <dt>Started</dt>
          <dd>{when(run.started_at_unix)}</dd>
          <dt>Finished</dt>
          <dd>{when(run.finished_at_unix)}</dd>
          <dt>Redacted</dt>
          <dd>{redacted(run.counts).toLocaleString()} items</dd>
          <dt>Left for later</dt>
          <dd>{run.deferred === 0 ? "None" : `${run.deferred} thread${run.deferred === 1 ? "" : "s"}`}</dd>
        </dl>
        {run.error && <p className="error">{run.error}</p>}
        <RunControls run={run} />
      </section>

      <section className="card" aria-labelledby="found">
        <h2 id="found">What it found</h2>
        {findings.length === 0 ? (
          <p className="empty">{run.finished_at_unix === null ? "Nothing yet." : "Nothing found."}</p>
        ) : (
          <TableWrap label="Findings per rule">
            <table>
              <thead>
                <tr>
                  <th scope="col">Rule</th>
                  <th scope="col">Found</th>
                </tr>
              </thead>
              <tbody>
                {findings.map(([rule, n]) => (
                  <tr key={rule}>
                    <td className="mono">{rule}</td>
                    <td>{n.toLocaleString()}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </TableWrap>
        )}
        {memoryOnly.length > 0 && (
          <p className="dim">
            Found only in memory, where joined or cut text shows them; the journal keeps them in a form no rule
            matches: {memoryOnly.map(([rule, n]) => `${rule} (${n})`).join(", ")}.
          </p>
        )}
        {tables.length > 0 && (
          <TableWrap label="Items per table">
            <table>
              <thead>
                <tr>
                  <th scope="col">Table</th>
                  <th scope="col">Scanned</th>
                  <th scope="col">Unchanged since</th>
                  <th scope="col">Redacted</th>
                </tr>
              </thead>
              <tbody>
                {tables.map(([table, t]) => (
                  <tr key={table}>
                    <td className="mono">{table}</td>
                    <td>{t.scanned.toLocaleString()}</td>
                    <td>{t.skipped.toLocaleString()}</td>
                    <td>{t.redacted.toLocaleString()}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </TableWrap>
        )}
      </section>

      <section className="card" aria-labelledby="deferred">
        <h2 id="deferred">Threads left for later</h2>
        <p className="dim">
          A thread that was running, or waiting for an approval, is scanned once it is idle. Until then it keeps its
          original text.
        </p>
        {run.deferred_threads.length === 0 ? (
          <p className="empty">None.</p>
        ) : (
          <ul className="redaction-deferred">
            {run.deferred_threads.map((t) => (
              <li key={t.thread_id}>
                <Link to={`/threads/${encodeURIComponent(t.thread_id)}`} className="mono">
                  {t.thread_id}
                </Link>{" "}
                <span className="dim small">
                  {t.state === "uncertain" ? "sweep uncertain; reconciliation required" : t.swept_at_unix === null ? "waiting" : <>scanned {when(t.swept_at_unix)}</>}
                </span>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="card" aria-labelledby="shards">
        <h2 id="shards">Shards</h2>
        <TableWrap label="Shard list">
          <table>
            <thead>
              <tr>
                <th scope="col">Pass</th>
                <th scope="col">Covers</th>
                <th scope="col">State</th>
                <th scope="col">Redacted</th>
              </tr>
            </thead>
            <tbody>
              {run.shard_list.map((s) => (
                <tr key={`${s.pass}-${s.idx}`}>
                  <td>{s.pass === 1 ? "First" : "Catch-up"}</td>
                  <td className="mono">{s.kind === "threads" ? `thread chains ${s.idx + 1}` : s.table_name}</td>
                  <td>
                    {s.state}
                    {s.failures > 0 && <span className="dim small"> · {s.failures} failed batch(es)</span>}
                    {s.error && <div className="error small">{s.error}</div>}
                  </td>
                  <td>{redacted(s.counts).toLocaleString()}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </TableWrap>
      </section>
      <NotReached run={run} />
    </>
  );
}
