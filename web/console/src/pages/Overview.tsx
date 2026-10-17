import { Link } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { StateBadge } from "../components/StateBadge";
import { sshHost } from "../format";
import { useMachines, useMe, useRecentAudit } from "../queries";
import { isTeamAdmin } from "../roles";
import type { Me } from "../types";
import { AuditTable } from "./AuditTable";

/** Every team's machines at a glance, and what happened lately for teams
 * the person administers. No prompt box: there are no threads yet. */
export function Overview() {
  const me = useMe();
  const teams = me.data?.teams ?? [];
  if (teams.length === 0) {
    return (
      <section className="empty">
        <h1>No teams yet</h1>
        <p>You're signed in, but not a member of any team. A team owner can add you by your email address.</p>
        {me.data?.user.instance_admin && (
          <p>
            As an instance admin you can create one: <code>hearth team create &lt;slug&gt; &lt;name&gt;</code>
          </p>
        )}
      </section>
    );
  }
  return (
    <>
      <div className="page-head">
        <h1>Overview</h1>
      </div>
      {teams.map((t) => (
        <TeamSummary key={t.slug} team={t} />
      ))}
    </>
  );
}

function TeamSummary({ team }: { team: Me["teams"][number] }) {
  const machines = useMachines(team.slug);
  const admin = isTeamAdmin(team.role);
  const audit = useRecentAudit(team.slug, admin);
  const slug = encodeURIComponent(team.slug);
  const running = machines.data?.filter((m) => m.state === "running").length ?? 0;
  return (
    <section className="card" aria-labelledby={`team-${team.slug}`}>
      <div className="card-head">
        <h2 id={`team-${team.slug}`}>
          {team.name} <span className="dim small">· you are {team.role === "member" ? "a" : "an"} {team.role}</span>
        </h2>
        {machines.data && (
          <span className="dim small">
            {running} of {machines.data.length} running
          </span>
        )}
      </div>
      {machines.error && <ErrorNote error={machines.error} what={`team ${team.slug}`} />}
      {machines.data?.length === 0 && <p className="dim">No machines you can see yet.</p>}
      {machines.data && machines.data.length > 0 && (
        <ul className="machine-list">
          {machines.data.map((m) => (
            <li key={m.id}>
              <Link to={`/machines/${slug}/${encodeURIComponent(m.name)}`} className="mono">
                {m.name}
              </Link>
              <StateBadge machine={m} />
              <span className="dim mono small">{sshHost(team.slug, m.name)}</span>
            </li>
          ))}
        </ul>
      )}
      <p className="links">
        <Link to={`/machines/${slug}`}>Machines</Link> · <Link to={`/teams/${slug}`}>Members</Link>
        {admin && (
          <>
            {" "}
            · <Link to={`/audit/${slug}`}>Audit log</Link>
          </>
        )}
      </p>
      {admin && (
        <>
          <h3>Recent activity</h3>
          {audit.error && <ErrorNote error={audit.error} what="the audit log" />}
          {audit.data?.rows.length === 0 && <p className="dim">Nothing recorded yet.</p>}
          {audit.data && audit.data.rows.length > 0 && <AuditTable rows={audit.data.rows} showMachine />}
        </>
      )}
    </section>
  );
}
