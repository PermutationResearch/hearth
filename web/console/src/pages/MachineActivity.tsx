import { ErrorNote } from "../components/ErrorNote";
import { ago, timestamp } from "../format";
import { useMachineAudit } from "../queries";

/** The latest audit rows for this machine; team admins only (the server's rule). */
export function MachineActivity({ team, name }: { team: string; name: string }) {
  const audit = useMachineAudit(team, name, true);
  return (
    <section aria-labelledby="activity" className="card">
      <h2 id="activity">Recent activity</h2>
      {audit.error && <ErrorNote error={audit.error} what="the audit log" />}
      {audit.data?.rows.length === 0 && <p className="dim">Nothing recorded yet.</p>}
      {audit.data && audit.data.rows.length > 0 && (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th scope="col">When</th>
                <th scope="col">Who</th>
                <th scope="col">Action</th>
                <th scope="col">Outcome</th>
              </tr>
            </thead>
            <tbody>
              {audit.data.rows.map((r) => (
                <tr key={r.id}>
                  <td className="nowrap">
                    <time dateTime={new Date(r.at_unix * 1000).toISOString()} title={timestamp(r.at_unix)}>
                      {ago(r.at_unix)}
                    </time>
                  </td>
                  <td>{r.actor_email ?? r.actor_kind}</td>
                  <td className="mono">{r.action}</td>
                  <td>
                    <span className={`outcome outcome-${r.outcome}`}>{r.outcome}</span>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
