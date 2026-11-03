import { HardDrive } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { ErrorNote } from "../components/ErrorNote";
import { HostCard } from "../components/HostCard";
import { useHosts, useMe } from "../queries";
import { EgressApprovals } from "./EgressApprovals";

// Instance admins only, the server's rule (`GET /api/v1/hosts`); the nav
// shows the page to them alone.

export function Hosts() {
  const me = useMe();
  const admin = !!me.data?.user.instance_admin;
  const hosts = useHosts(admin);
  const list = hosts.data ?? [];
  const running = list.reduce((n, h) => n + h.running, 0);
  const machines = list.reduce((n, h) => n + h.machines, 0);
  const cordoned = list.filter((h) => !h.schedulable).length;
  return (
    <ConsolePage title="Hosts" area="Manage" icon={HardDrive} description="The computers your machines run on, and what they have left.">
      {me.data && !admin && <p className="fleet-summary">Hosts are shown to instance admins.</p>}
      {hosts.error && <ErrorNote error={hosts.error} what="hosts" />}
      {admin && hosts.isPending && <p role="status">Loading hosts…</p>}
      {list.length > 0 && (
        <>
          <p className="fleet-summary">
            {list.length} {list.length === 1 ? "host" : "hosts"}, {running} of {machines} machines running.
            {cordoned > 0 && ` ${cordoned} cordoned.`}
            <span className="dim"> Usage measured on each host, every 15 seconds.</span>
          </p>
          <ul className="fleet-grid" aria-label="Hosts">
            {list.map((h) => (
              <li key={h.name}>
                <HostCard host={h} />
              </li>
            ))}
          </ul>
        </>
      )}
      {hosts.data?.length === 0 && <p className="fleet-summary">No host is enrolled yet.</p>}
      {admin && <EgressApprovals />}
    </ConsolePage>
  );
}
