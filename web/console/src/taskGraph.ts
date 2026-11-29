import type { Task, TaskState } from "./types";

/** The most open tasks the graph draws; the rest stay on the board and in
 * the list. */
export const GRAPH_CAP = 150;

const OPEN_STATES: TaskState[] = ["ready", "claimed", "stale", "blocked"];
const LABEL_UNSAFE = /[^\p{L}\p{N} .,:'/_-]/gu;
const WHITESPACE = /\s+/g;

/** A Mermaid flowchart of a machine's open tasks and what blocks them
 * (docs/plans/tasks-surface.md TS-D5): each open blocker points at the task
 * waiting on it. Over `cap` open tasks, it draws the ones that unblock the
 * most. Labels keep letters, digits and plain punctuation only, so a title
 * cannot change the diagram. */
export function taskGraph(tasks: Task[], cap = GRAPH_CAP): { source: string; shown: Task[]; omitted: number } {
  const open = tasks.filter((t) => t.status === "open");
  const shown = [...open]
    .sort((a, b) => b.unblocks - a.unblocks || a.id - b.id)
    .slice(0, cap)
    .sort((a, b) => a.id - b.id);
  const ids = new Set(shown.map((t) => t.id));
  const lines = ["flowchart LR"];
  for (const t of shown) lines.push(`  t${t.id}["${t.id}. ${label(t.title)}"]:::${t.state}`);
  for (const t of shown) {
    for (const blocker of t.open_blockers) if (ids.has(blocker)) lines.push(`  t${blocker} --> t${t.id}`);
  }
  for (const state of OPEN_STATES) lines.push(`  classDef ${state} ${STYLE[state]}`);
  return { source: lines.join("\n"), shown, omitted: open.length - shown.length };
}

const STYLE: Record<string, string> = {
  ready: "stroke:#2f9e44,stroke-width:2px",
  claimed: "stroke:#1971c2,stroke-width:2px",
  stale: "stroke:#e8590c,stroke-width:2px,stroke-dasharray:4 3",
  blocked: "stroke:#868e96",
};

/** A title as a node label: letters, digits, spaces and . , : ' / _ - only,
 * at most 60 characters. */
export function label(title: string): string {
  const plain = title
    .replace(LABEL_UNSAFE, " ")
    .replace(WHITESPACE, " ")
    .trim();
  return plain.length > 60 ? `${plain.slice(0, 59)}…` : plain;
}
