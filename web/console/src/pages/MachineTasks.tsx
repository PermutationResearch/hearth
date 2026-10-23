import { type FormEvent, useState } from "react";
import { Link, useParams, useSearchParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { Diagram } from "../components/Pictures";
import { Board, List, type Pending, PendingDialog, type TaskControls, TaskPanel } from "../components/TaskViews";
import { useMachine, useTaskActions, useTasks } from "../queries";
import { can } from "../roles";
import { taskGraph } from "../taskGraph";
import type { Task } from "../types";

/** The server's limits (migration 9). */
export const TITLE_MAX = 200;
export const DETAIL_MAX = 4000;

type View = "board" | "graph" | "list";
const VIEWS: { view: View; label: string }[] = [
  { view: "board", label: "Board" },
  { view: "graph", label: "Graph" },
  { view: "list", label: "List" },
];

/** What is wrong with a new task as typed, if anything. */
export function taskProblem(title: string, detail: string): string | null {
  const t = title.trim();
  if (t === "") return "Say what the task is.";
  if ([...t].length > TITLE_MAX) return `A title has at most ${TITLE_MAX} characters.`;
  if ([...detail].length > DETAIL_MAX) return `A detail has at most ${DETAIL_MAX.toLocaleString()} characters.`;
  return null;
}

/** A machine's task graph for people (docs/plans/tasks-surface.md, phase 2):
 * a board by state, a graph of what blocks what, and a list ranked by what a
 * task unblocks. A task opens in a dialog with its history. Editors add and
 * close tasks, release a thread's claim, and start a thread on a ready task. */
export function MachineTasks() {
  const { team = "", name = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const view: View = VIEWS.some((v) => v.view === params.get("view")) ? (params.get("view") as View) : "board";
  const opened = Number(params.get("task")) || null;
  const machine = useMachine(team, name);
  const tasks = useTasks(team, name, true);
  const steer = can(machine.data?.my_role, "steer");
  const [pending, setPending] = useState<Pending>(null);
  const { release } = useTaskActions(team);
  const set = (key: string, value: string | null) => {
    const next = new URLSearchParams(params);
    if (value == null) next.delete(key);
    else next.set(key, value);
    setParams(next);
  };
  const all = tasks.data ?? [];
  const controls: TaskControls = {
    steer: () => steer,
    open: (_machine, id) => set("task", String(id)),
    start: (task) => setPending({ kind: "start", task, machine: name }),
    close: (task) => setPending({ kind: "close", task, machine: name }),
    release: (task) => release.mutate({ machine: name, id: task.id }),
    machineOf: () => name,
  };
  return (
    <>
      <p className="crumbs">
        <Link to={`/machines/${encodeURIComponent(team)}`}>Machines</Link> <span aria-hidden="true">/</span>{" "}
        <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(name)}`} className="mono">
          {name}
        </Link>{" "}
        <span aria-hidden="true">/</span> Tasks
      </p>
      <div className="page-head">
        <div>
          <h1>Tasks</h1>
          <p className="sub">
            The task graph of <span className="mono">{name}</span>, shared by every thread on it. A task is ready when
            nothing it waits on is open.
          </p>
        </div>
      </div>
      {machine.error && <ErrorNote error={machine.error} what={`${team}/${name}`} />}
      {tasks.error && <ErrorNote error={tasks.error} what="the tasks" />}
      {release.error && <ErrorNote error={release.error} what="the claim" />}
      <div className="view-tabs" role="tablist" aria-label="Show the tasks as">
        {VIEWS.map((v) => (
          <button
            key={v.view}
            type="button"
            role="tab"
            aria-selected={view === v.view}
            className={view === v.view ? "" : "secondary"}
            onClick={() => set("view", v.view === "board" ? null : v.view)}
          >
            {v.label}
          </button>
        ))}
      </div>
      {tasks.isPending && <p role="status">Loading tasks…</p>}
      {tasks.data && view === "board" && <Board tasks={all} controls={controls} />}
      {tasks.data && view === "graph" && <Graph tasks={all} open={(id) => controls.open(name, id)} />}
      {tasks.data && view === "list" && <List tasks={all} controls={controls} />}
      {steer && tasks.data && <AddTask team={team} machine={name} tasks={all} />}
      {opened != null && (
        <TaskPanel
          team={team}
          machine={name}
          id={opened}
          tasks={all}
          controls={controls}
          onClose={() => set("task", null)}
        />
      )}
      <PendingDialog team={team} pending={pending} onDone={() => setPending(null)} />
    </>
  );
}

function Graph({ tasks, open }: { tasks: Task[]; open: (id: number) => void }) {
  const { source, shown, omitted } = taskGraph(tasks);
  if (shown.length === 0) {
    return (
      <section className="card">
        <p className="dim">No open tasks to draw.</p>
      </section>
    );
  }
  return (
    <section className="card" aria-labelledby="task-graph">
      <h2 id="task-graph">What blocks what</h2>
      <p className="dim small">Each arrow goes from a task to one that waits on it. Closed tasks are not drawn.</p>
      {omitted > 0 && (
        <p className="small state-warn" role="note">
          Showing the {shown.length} tasks that unblock the most; {omitted} more are on the board and in the list.
        </p>
      )}
      <Diagram source={source} done label={`The task graph of ${shown.length} open tasks`} />
      <h3 className="small">Open a task</h3>
      <ul className="task-chips">
        {shown.map((t) => (
          <li key={t.id}>
            <button type="button" className="secondary small" onClick={() => open(t.id)}>
              #{t.id} {t.title}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

function AddTask({ team, machine, tasks }: { team: string; machine: string; tasks: Task[] }) {
  const { add } = useTaskActions(team);
  const [title, setTitle] = useState("");
  const [detail, setDetail] = useState("");
  const [blockers, setBlockers] = useState<number[]>([]);
  const [parent, setParent] = useState("");
  const [tried, setTried] = useState(false);
  const problem = taskProblem(title, detail);
  const open = tasks.filter((t) => t.status === "open");
  function submit(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (problem) return;
    add.mutate(
      { machine, title: title.trim(), detail, blocked_by: blockers, parent: parent ? Number(parent) : null },
      {
        onSuccess: () => {
          setTitle("");
          setDetail("");
          setBlockers([]);
          setParent("");
          setTried(false);
        },
      },
    );
  }
  return (
    <section className="card" aria-labelledby="add-task">
      <h2 id="add-task">Add a task</h2>
      <form onSubmit={submit} noValidate>
        <Field label="Title" error={tried ? (problem ?? undefined) : undefined}>
          <input value={title} onChange={(e) => setTitle(e.target.value)} />
        </Field>
        <Field label="Detail (optional)" hint="What done looks like, or how to check it.">
          <textarea rows={3} value={detail} onChange={(e) => setDetail(e.target.value)} />
        </Field>
        {open.length > 0 && (
          <fieldset className="task-blockers">
            <legend className="small">Waits on (optional)</legend>
            {open.map((t) => (
              <label key={t.id} className="small">
                <input
                  type="checkbox"
                  checked={blockers.includes(t.id)}
                  onChange={(e) =>
                    setBlockers(e.target.checked ? [...blockers, t.id] : blockers.filter((b) => b !== t.id))
                  }
                />{" "}
                #{t.id} {t.title}
              </label>
            ))}
          </fieldset>
        )}
        {tasks.length > 0 && (
          <Field label="Part of (optional)">
            <select value={parent} onChange={(e) => setParent(e.target.value)}>
              <option value="">No parent</option>
              {tasks.map((t) => (
                <option key={t.id} value={t.id}>
                  #{t.id} {t.title}
                </option>
              ))}
            </select>
          </Field>
        )}
        {add.error && <ErrorNote error={add.error} what="the new task" />}
        <button type="submit" disabled={add.isPending}>
          {add.isPending ? "Adding…" : "Add task"}
        </button>
      </form>
    </section>
  );
}
