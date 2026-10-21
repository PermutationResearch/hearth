import { ArrowUpRight, Box, Clock3, Server } from "lucide-react";
import { useState } from "react";
import { Link, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { StateBadge } from "../components/StateBadge";
import { minutes, sshHost } from "../format";
import { useMachineUsage, useMachines, useMe } from "../queries";
import { CreateMachineDialog } from "./CreateMachineDialog";
import { PowerButton } from "./PowerButton";
import { MachineResources } from "../components/MachineResources";
import { STROKE } from "../components/Glyphs";

export function MachinesList() {
  const { team = "" } = useParams();
  const me = useMe();
  const machines = useMachines(team);
  const usage = useMachineUsage(team);
  const usageOf = new Map(usage.data?.map((u) => [u.machine, u]));
  const otherBuild = usage.data?.filter((u) => u.host_build === "different").length ?? 0;
  const [creating, setCreating] = useState(false);
  const membership = me.data?.teams.find((t) => t.slug === team);

  return (
    <div className="machine-dashboard machine-list-page">
      <div className="page-head">
        <div>
          <p className="machine-eyebrow">Your workspace</p>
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
        <>
          <p className="machine-list-summary">
            {machines.data.length} {machines.data.length === 1 ? "machine" : "machines"}
            <span aria-hidden="true"> · </span>
            {machines.data.filter((m) => m.state === "running").length} running
            {usage.data ? (
              <span className="dim"> · Usage measured on each host, refreshed every 15 seconds.</span>
            ) : (
              <span className="dim"> · Resources show configured capacity, not live usage.</span>
            )}
            {otherBuild > 0 && (
              <span> · {otherBuild} on a host running another Hearth build</span>
            )}
          </p>
          <ul className="machine-card-grid" aria-label="Machines">
            {machines.data.map((m) => (
              <li key={m.id}>
                <article className="machine-card" aria-labelledby={`machine-${m.id}`}>
                  <header className="machine-card-head">
                    <span className="machine-emblem"><Server size={20} strokeWidth={STROKE} aria-hidden="true" /></span>
                    <div className="machine-card-name">
                      <h2 id={`machine-${m.id}`}>
                        <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}`}>{m.name}</Link>
                      </h2>
                      <p className="dim mono small">{sshHost(team, m.name)}</p>
                    </div>
                    <StateBadge machine={m} />
                  </header>
                  <MachineResources machine={m} usage={usageOf.get(m.id)} compact />
                  <dl className="machine-card-details">
                    <div><dt><Box size={14} strokeWidth={STROKE} aria-hidden="true" /> Image</dt><dd>{m.image}</dd></div>
                    <div><dt><Clock3 size={14} strokeWidth={STROKE} aria-hidden="true" /> Idle stop</dt><dd>{minutes(m.idle_stop_minutes)}</dd></div>
                    <div><dt>Your role</dt><dd>{m.my_role ?? "—"}</dd></div>
                  </dl>
                  <footer className="machine-card-actions">
                    <Link className="machine-open" to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}`} aria-label={`Open ${m.name}`}>
                      Open machine <ArrowUpRight size={16} strokeWidth={STROKE} aria-hidden="true" />
                    </Link>
                    <PowerButton team={team} machine={m} />
                  </footer>
                </article>
              </li>
            ))}
          </ul>
        </>
      )}
      <CreateMachineDialog team={team} open={creating} onClose={() => setCreating(false)} />
    </div>
  );
}
