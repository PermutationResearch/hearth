import { useId } from "react";
import { Link } from "react-router";
import { useTasks, useThreads } from "../queries";
import { ErrorNote } from "./ErrorNote";

const taskNeedsAttention = (state: string) => state === "blocked" || state === "stale";
const workerNeedsAttention = (state: string) => ["waiting_approval", "waiting_budget", "paused_access", "failed"].includes(state);

/** Read-only view of the coordinator's related work, using existing records. */
export function MissionBoard({ team, machine, threadId }: { team: string; machine: string; threadId: string }) {
  const heading = useId();
  const tasks = useTasks(team, machine, true);
  const threads = useThreads(team, machine);
  const children = threads.data?.filter((thread) => thread.parent_thread_id === threadId);
  const related = children && tasks.data?.filter((task) =>
    task.fleet?.coordinator === threadId || task.claimed_by === threadId ||
    children.some((child) => task.claimed_by === child.id));
  const attentionTasks = related?.filter((task) => taskNeedsAttention(task.state)).length ?? 0;
  const attentionWorkers = children?.filter((child) => workerNeedsAttention(child.state)).length ?? 0;
  const orderedTasks = related && [...related].sort((a, b) => Number(taskNeedsAttention(b.state)) - Number(taskNeedsAttention(a.state)));
  const orderedChildren = children && [...children].sort((a, b) => Number(workerNeedsAttention(b.state)) - Number(workerNeedsAttention(a.state)));
  const taskPath = `/machines/${encodeURIComponent(team)}/${encodeURIComponent(machine)}/tasks`;

  return <section className="card" aria-labelledby={heading}>
    <div className="card-head"><h2 id={heading}>Mission overview</h2></div>
    <p className="dim small">Tasks and direct child threads related to this conversation. Fleet proposals and their verification are below.</p>
    {related && children && !tasks.error && !threads.error && <p className="small" role="status">
      {attentionTasks} blocked or stale {attentionTasks === 1 ? "task" : "tasks"} · {attentionWorkers} {attentionWorkers === 1 ? "worker needs" : "workers need"} attention
    </p>}
    <h3>Related tasks</h3>
    {(tasks.isPending || threads.isPending) && <p role="status">Loading related tasks…</p>}
    {tasks.error && <ErrorNote error={tasks.error} what="related tasks" />}
    {threads.error && <ErrorNote error={threads.error} what="child workers" />}
    {orderedTasks && (orderedTasks.length === 0 ? <p className="dim small">No related tasks yet.</p> : <ul className="task-chips" aria-label="Related tasks">
      {orderedTasks.map((task) => <li key={task.id}>
        <Link to={`${taskPath}?task=${task.id}`}>#{task.id} <span>{task.title}</span></Link>{" "}
        <span className="tag">{task.state.replaceAll("_", " ")}</span>
      </li>)}
    </ul>)}
    <h3>Child workers</h3>
    {threads.isPending && <p role="status">Loading child workers…</p>}
    {orderedChildren && (orderedChildren.length === 0 ? <p className="dim small">No child workers yet.</p> : <ul className="task-chips" aria-label="Child workers">
      {orderedChildren.map((child) => <li key={child.id}>
        <Link to={`/threads/${encodeURIComponent(child.id)}`}>{child.title}</Link>{" "}
        <span className="tag">{child.state.replaceAll("_", " ")}</span>
      </li>)}
    </ul>)}
  </section>;
}
