import { CreateTeam } from "../components/CreateTeam";
import { ArrowUpRight, Building2, Plus } from "lucide-react";
import { useState } from "react";
import { Link } from "react-router";
import { ConsolePage } from "../components/ConsolePage";
import { ErrorNote } from "../components/ErrorNote";
import { useMe } from "../queries";

export function TeamsPage() {
  const me = useMe();
  const [creating, setCreating] = useState(false);
  const teams = me.data?.teams ?? [];
  return <ConsolePage title="Teams" icon={Building2} description="Your shared workspaces for machines, agents and knowledge."
    actions={me.data?.user.instance_admin && <button type="button" onClick={() => setCreating(true)}><Plus size={14} aria-hidden="true" />Create team</button>}>
    {me.error && <ErrorNote error={me.error} what="your teams" />}
    {me.isPending && <p role="status">Loading teams…</p>}
    {me.data && <section className="workspace-list"><header><h2>All teams</h2><span>{teams.length} {teams.length === 1 ? "team" : "teams"}</span></header><div className="workspace-list-scroll"><table aria-label="Your teams"><thead><tr><th scope="col">Team</th><th scope="col">Your role</th><th scope="col">Members</th></tr></thead><tbody>{teams.length ? teams.map(team => <tr key={team.slug}><td><Link className="team-directory-name" aria-label={team.name} to={`/machines/${encodeURIComponent(team.slug)}`}><span className="team-monogram" aria-hidden="true">{team.name.slice(0, 2).toUpperCase()}</span><span>{team.name}<small>{team.slug}</small></span></Link></td><td>{team.role}</td><td><Link to={`/teams/${encodeURIComponent(team.slug)}`}>Manage members<ArrowUpRight size={12} aria-hidden="true" /></Link></td></tr>) : <tr><td colSpan={3}><div className="workspace-list-empty"><Building2 size={23} strokeWidth={1.25} aria-hidden="true" /><h2>No teams yet</h2><p>{me.data.user.instance_admin ? "Create a team to organize your machines, agents and shared work." : <>Ask a team owner to add <strong>{me.data.user.email ?? "your account"}</strong> from their Members page.</>}</p></div></td></tr>}</tbody></table></div></section>}
    <CreateTeam open={creating} close={() => setCreating(false)} />
  </ConsolePage>;
}
