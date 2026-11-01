import { useState } from "react";
import { Link } from "react-router";
import { RefreshCw, Search } from "lucide-react";
import { useTeammates, useThreads } from "../queries";
import { THREAD_STATE } from "../threads";
import type { Teammate, Thread } from "../types";
import { ago } from "../format";
import { ErrorNote } from "./ErrorNote";
import { StatusGlyph } from "./Glyphs";
import { WaitsOnYou } from "../session/chips";

type Group = "Needs attention" | "Working" | "Idle" | "Stopped or failed";
const groups: Group[] = ["Needs attention", "Working", "Idle", "Stopped or failed"];
function threadGroup(thread: Thread): Group {
  if (["waiting_approval", "waiting_budget", "paused_access"].includes(thread.state)) return "Needs attention";
  if (thread.state === "running") return "Working";
  return thread.state === "idle" ? "Idle" : "Stopped or failed";
}
function mateGroup(mate: Teammate): Group {
  if (mate.status === "waiting") return "Needs attention";
  return mate.status === "working" ? "Working" : "Idle";
}

/** Session subagents and named teammates, backed by their existing data and controls. */
export function AgentsPanel({ thread, onCompare }: { thread: Thread; onCompare: (id: string) => void }) {
  const [search, setSearch] = useState("");
  const threads = useThreads(thread.team, thread.machine ?? "");
  const teammates = useTeammates(thread.team);
  const query = search.trim().toLocaleLowerCase();
  const matches = (...values: (string | null | undefined)[]) => values.some(value => value?.toLocaleLowerCase().includes(query));
  const children = (threads.data ?? []).filter(child => child.parent_thread_id === thread.id && matches(child.title, child.teammate_handle));
  const mates = (teammates.data ?? []).filter(mate => matches(mate.name, mate.handle, mate.current?.title));
  const hasResults = children.length > 0 || mates.length > 0;
  return <section className="agents-panel" aria-label="Agents and team">
    <div className="agents-panel-heading"><h2>Agents</h2><div className="agents-panel-actions"><button type="button" className="icon-button" aria-label="Refresh agents" title="Refresh agents" disabled={threads.isFetching || teammates.isFetching} onClick={() => { if (thread.machine) void threads.refetch(); void teammates.refetch(); }}><RefreshCw size={14} aria-hidden="true" /></button><Link to={`/teammates/${encodeURIComponent(thread.team)}`}>Manage team</Link></div></div>
    <label className="agents-search"><Search size={14} aria-hidden="true" /><span className="visually-hidden">Search agents</span><input type="search" placeholder="Search agents…" value={search} onChange={event => setSearch(event.target.value)} /></label>
    {(threads.isPending && thread.machine || teammates.isPending) && <p role="status" className="dim small">Loading agents…</p>}
    {threads.error && <ErrorNote error={threads.error} what="session agents" />}
    {teammates.error && <ErrorNote error={teammates.error} what="teammates" />}
    {!thread.machine && <p className="dim small">This thread’s machine was deleted; its subagents are unavailable.</p>}
    {groups.map(group => {
      const childGroup = children.filter(child => threadGroup(child) === group);
      const mateGroupItems = mates.filter(mate => mateGroup(mate) === group);
      const count = childGroup.length + mateGroupItems.length;
      if (!count) return null;
      return <section key={group} className="agents-group" aria-label={`${group} agents`}>
        <h3>{group} <span>{count}</span></h3>
        <ul>
          {childGroup.map(child => <li key={`thread-${child.id}`} className="agents-entry">
            <StatusGlyph state={child.state} />
            <div className="agents-entry-main"><Link to={`/threads/${encodeURIComponent(child.id)}`} title={child.title}>{child.title}</Link><span>{child.state === "waiting_approval" ? <WaitsOnYou /> : THREAD_STATE[child.state].label} · Session agent · {ago(child.updated_at_unix)}</span></div>
            <button type="button" className="quiet small agents-compare" onClick={() => onCompare(child.id)} aria-label={`Compare ${child.title}`}>Compare</button>
          </li>)}
          {mateGroupItems.map(mate => <li key={`mate-${mate.id}`} className="agents-entry">
            <span className={`agents-status agents-status-${mate.status}`} aria-hidden="true" />
            <div className="agents-entry-main"><Link to={`/teammates/${encodeURIComponent(thread.team)}/${encodeURIComponent(mate.handle)}`} title={mate.name}>{mate.name}</Link><span>@{mate.handle} · {mate.status === "waiting" ? "Waits for you" : mate.status === "working" ? "Working" : "Idle"}{mate.waiting > 0 ? ` · ${mate.waiting} queued` : ""}</span>{mate.current && <Link className="agents-current" to={`/threads/${encodeURIComponent(mate.current.id)}`} title={mate.current.title}>Open work: {mate.current.title}</Link>}</div>
            <Link className="agents-manage" to={`/teammates/${encodeURIComponent(thread.team)}/${encodeURIComponent(mate.handle)}`} aria-label={`Manage ${mate.name}`}>Manage</Link>
          </li>)}
        </ul>
      </section>;
    })}
    {!hasResults && (!thread.machine || !threads.isPending) && !teammates.isPending && !threads.error && !teammates.error && <p className="agents-empty">{query ? "No agents match your search." : "No session agents or teammates yet."}</p>}
  </section>;
}
