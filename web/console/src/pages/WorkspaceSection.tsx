import { ArrowUpRight, type LucideIcon } from "lucide-react";
import { Link, Navigate } from "react-router";
import { ConsolePage } from "../components/ConsolePage";
import { useWorkspace } from "../components/Shell";
import { useMe } from "../queries";

/** Teamless destinations explain setup; real teams use the existing authorized routes. */
export function WorkspaceSection({ title, section, description, icon: Icon }: { title: string; section: string; description: string; icon: LucideIcon }) {
  const me = useMe();
  const { team } = useWorkspace();
  const selected = me.data?.teams.find(item => item.slug === team) ?? me.data?.teams[0];
  if (selected) return <Navigate to={`/${section}/${encodeURIComponent(selected.slug)}`} replace />;
  return <ConsolePage title={title} icon={Icon} description={description}>
    <section className="workspace-welcome"><span className="console-empty-symbol" aria-hidden="true"><Icon size={28} strokeWidth={1.25} /></span><span className="console-eyebrow">Workspace setup</span><h2>{title === "Audit" ? "Audit logs" : title} need a team</h2><p>A team connects your machines, tasks, agents and shared knowledge. Create or join a team to start using {title.toLowerCase()}.</p><Link className="button" to="/teams">Go to teams<ArrowUpRight size={14} aria-hidden="true" /></Link><span className="workspace-welcome-note">Your wallet and personal settings are already available.</span></section>
  </ConsolePage>;
}
