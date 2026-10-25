import { ChevronRight, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import "./ConsolePage.css";

/** Shared hierarchy for workspace tools, with page-specific content below. */
export function ConsolePage({ title, description, icon: Icon, area = "Workspace", actions, children }: {
  title: string; description: string; icon: LucideIcon; area?: string; actions?: ReactNode; children: ReactNode;
}) {
  return <div className="console-page">
    <div className="console-location"><span>{area}</span><ChevronRight size={12} aria-hidden="true" /><span>{title}</span></div>
    <header className="console-heading"><div className="console-title"><span className="console-title-icon"><Icon size={20} strokeWidth={1.5} aria-hidden="true" /></span><div><h1>{title}</h1><p>{description}</p></div></div>{actions}</header>
    {children}
  </div>;
}
