import { Link } from "react-router";

import type { TaskEvidenceItem } from "../types";

export function TaskEvidence({ taskId, items }: { taskId: number; items: TaskEvidenceItem[] }) {
  return <section aria-label={`Evidence for task #${taskId}`}>
    <h3 className="small">Task evidence</h3>
    {items.length === 0 ? <p className="dim small">No linked evidence available to you.</p> : <ul className="task-history">
      {items.map(item => <li key={item.id} className="small">
        <strong>{item.title}</strong> <span className="tag">{item.status}</span>
        <p>{item.excerpt}</p>
        <Link to={item.source.kind === "thread" ? `/threads/${encodeURIComponent(item.source.threadId)}#event-${item.source.eventSeq}` : item.source.kind === "team_note" ? `/notes/${encodeURIComponent(item.source.team)}#note-${item.source.noteId}` : `/account/notes#note-${item.source.noteId}`}>Open source</Link> <span className="dim">{item.source.kind === "thread" ? `Memory ${item.source.level}:${item.source.idx}` : `Note #${item.source.noteId}`}</span>
      </li>)}
    </ul>}
  </section>;
}
