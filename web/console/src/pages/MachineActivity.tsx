import { ErrorNote } from "../components/ErrorNote";
import { useMachineAudit } from "../queries";
import { AuditTable } from "./AuditTable";

/** The latest audit rows for this machine; team admins only (the server's rule). */
export function MachineActivity({ team, name }: { team: string; name: string }) {
  const audit = useMachineAudit(team, name, true);
  return (
    <section aria-labelledby="activity" className="card">
      <h2 id="activity">Recent activity</h2>
      {audit.error && <ErrorNote error={audit.error} what="the audit log" />}
      {audit.data?.rows.length === 0 && <p className="dim">Nothing recorded yet.</p>}
      {audit.data && audit.data.rows.length > 0 && <AuditTable rows={audit.data.rows} />}
    </section>
  );
}
