import { useState } from "react";
import { Link, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { StateBadge } from "../components/StateBadge";
import { minutes, size, sshHost } from "../format";
import { useMachines, useMe } from "../queries";
import { CreateMachineDialog } from "./CreateMachineDialog";
import { PowerButton } from "./PowerButton";
import { TableWrap } from "../components/TableWrap";

export function MachinesList() {
  const { team = "" } = useParams();
  const me = useMe();
  const machines = useMachines(team);
  const [creating, setCreating] = useState(false);
  const membership = me.data?.teams.find((t) => t.slug === team);

  return (
    <>
      <div className="page-head">
        <div>
          <h1>Machines</h1>
          <p className="sub">{membership ? membership.name : team}</p>
        </div>
        {membership && (
          <button type="button" onClick={() => setCreating(true)}>
            New machine
          </button>
        )}
      </div>

      {machines.error && <ErrorNote error={machines.error} what={`team ${team}`} />}
      {machines.isPending && <p role="status">Loading machines…</p>}
      {machines.data?.length === 0 && (
        <section className="empty">
          <p>No machines you can see in this team yet.</p>
          {membership && <p>Create one here, or from a terminal: <code>hearth machine create {team}/dev --image ubuntu</code></p>}
        </section>
      )}
      {machines.data && machines.data.length > 0 && (
        <TableWrap label="Machines">
          <table>
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">State</th>
                <th scope="col">Size</th>
                <th scope="col">Image</th>
                <th scope="col">Idle stop</th>
                <th scope="col">Your role</th>
                <th scope="col">
                  <span className="visually-hidden">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {machines.data.map((m) => (
                <tr key={m.id}>
                  <td>
                    <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}`} className="mono">
                      {m.name}
                    </Link>
                    <div className="dim mono small">{sshHost(team, m.name)}</div>
                  </td>
                  <td>
                    <StateBadge machine={m} />
                  </td>
                  <td className="nowrap">{size(m)}</td>
                  <td className="mono">{m.image}</td>
                  <td className="nowrap">{minutes(m.idle_stop_minutes)}</td>
                  <td>{m.my_role ?? "—"}</td>
                  <td className="actions">
                    <PowerButton team={team} machine={m} />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </TableWrap>
      )}
      <CreateMachineDialog team={team} open={creating} onClose={() => setCreating(false)} />
    </>
  );
}
