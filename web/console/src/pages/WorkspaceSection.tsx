import { type LucideIcon } from "lucide-react";
import { Navigate } from "react-router";
import { ConsolePage } from "../components/ConsolePage";
import { useWorkspace } from "../components/Shell";
import { TeamSetupNotice } from "../components/TeamSetupNotice";
import { useMe } from "../queries";

const CONTENT: Record<string, { columns: string[]; heading: string; detail: string }> = {
  machines: { columns: ["Machine", "Status", "Resources", "Activity"], heading: "No machines connected", detail: "Your persistent development environments will appear here." },
  teammates: { columns: ["Teammate", "Machine", "Status"], heading: "No teammates yet", detail: "Give an agent a role, a machine and a repeatable way to work." },
  notes: { columns: ["Note", "Updated"], heading: "No shared notes yet", detail: "Keep the context and conventions your agents should remember." },
  skills: { columns: ["Skill", "Description", "Version", "Status"], heading: "No skills yet", detail: "Save the procedures your agents can reuse across conversations." },
  papercuts: { columns: ["Issue", "Occurrences", "Status"], heading: "No issues recorded", detail: "Friction reported by your team and agents will appear here." },
  audit: { columns: ["When", "Actor", "Action", "Outcome"], heading: "No team activity to display", detail: "Review actions and changes once a team is selected." },
};

/** Render the section's structure before setup; real memberships use authorized routes. */
export function WorkspaceSection({ title, section, description, icon: Icon }: { title: string; section: string; description: string; icon: LucideIcon }) {
  const me = useMe();
  const { team } = useWorkspace();
  const selected = me.data?.teams.find(item => item.slug === team) ?? me.data?.teams[0];
  if (selected) return <Navigate to={`/${section}/${encodeURIComponent(selected.slug)}`} replace />;
  const content = CONTENT[section];
  return <ConsolePage title={title} icon={Icon} description={description}>
    <TeamSetupNotice />
    {section === "tasks" ? <div className="workspace-empty-board" role="region" aria-label="Tasks board">{["Ready", "In progress", "Blocked", "Done"].map(label => <section key={label}><h2><span aria-hidden="true" />{label}</h2><p>No tasks to display</p></section>)}</div>
      : content && <section className="workspace-list"><header><h2>All {title.toLowerCase()}</h2><span>Team workspace</span></header><div className="workspace-list-scroll"><table aria-label={title}><thead><tr>{content.columns.map(column => <th key={column} scope="col">{column}</th>)}</tr></thead><tbody><tr><td colSpan={content.columns.length}><div className="workspace-list-empty"><Icon size={23} strokeWidth={1.25} aria-hidden="true" /><h2>{content.heading}</h2><p>{content.detail}</p></div></td></tr></tbody></table></div></section>}
  </ConsolePage>;
}
