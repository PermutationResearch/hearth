import { type FormEvent, useState } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { Diagram } from "../components/Pictures";
import { TableWrap } from "../components/TableWrap";
import { ago, timestamp } from "../format";
import { useMachine, useMe, useTask, useTaskActions, useTasks } from "../queries";
import { can } from "../roles";
import { taskGraph } from "../taskGraph";
import type { Task, TaskEvent, TaskState, ThreadMode } from "../types";

/** The server's limits (migration 9). */
export const TITLE_MAX = 200;
export const DETAIL_MAX = 4000;
export const NOTE_MAX = 2000;

const WEEK = 7 * 24 * 60 * 60;

type View = "board" | "graph" | "list";
const VIEWS: { view: View; label: string }[] = [
  { view: "board", label: "Board" },
  { view: "graph", label: "Graph" },
  { view: "list", label: "List" },
];

/** The board's columns, from the states the server computes (TS-D5). */
export const COLUMNS: { state: TaskState; title: string }[] = [
  { state: "ready", title: "Ready" },
  { state: "claimed", title: "Claimed" },
  { state: "stale", title: "Stale claim" },
  { state: "blocked", title: "Blocked" },
  { state: "done", title: "Done" },
  { state: "dropped", title: "Dropped" },
];

/** What is wrong with a new task as typed, if anything. */
export function taskProblem(title: string, detail: string): string | null {
  const t = title.trim();
  if (t === "") return "Say what the task is.";
  if ([...t].length > TITLE_MAX) return `A title has at most ${TITLE_MAX} characters.`;
  if ([...detail].length > DETAIL_MAX) return `A detail has at most ${DETAIL_MAX.toLocaleString()} characters.`;
  return null;
}

/** On the board: every open task, and tasks closed in the last 7 days. */
export function onBoard(t: Task, now = Date.now() / 1000): boolean {
  return t.status === "open" || (t.closed_at_unix ?? 0) > now - WEEK;
}

/** A machine's task graph for people (docs/plans/tasks-surface.md, phase 2):
 * a board by state, a graph of what blocks what, and a list ranked by what a
 * task unblocks. A task opens in a panel with its history. Editors add and
 * close tasks, release a thread's claim, and start a thread on a ready task. */
export function MachineTasks() {
  const { team = "", name = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const view: View = VIEWS.some((v) => v.view === params.get("view")) ? (params.get("view") as View) : "board";
  const opened = Number(params.get("task")) || null;
  const machine = useMachine(team, name);
  const tasks = useTasks(team, name, true);
  const steer = can(machine.data?.my_role, "steer");
  const [closing, setClosing] = useState<Task | null>(null);
  const [starting, setStarting] = useState<Task | null>(null);
  const actions = useTaskActions(team, name);
  const set = (key: string, value: string | null) => {
    const next = new URLSearchParams(params);
    if (value == null) next.delete(key);
    else next.set(key, value);
    setParams(next);
  };
  const open = (id: number) => set("task", String(id));
  const all = tasks.data ?? [];
  const controls: TaskControls = {
    steer,
    open,
    start: setStarting,
    close: setClosing,
    release: (t) => actions.release.mutate(t.id),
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
      {actions.release.error && <ErrorNote error={actions.release.error} what="the claim" />}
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
      {tasks.data && view === "graph" && <Graph tasks={all} open={open} />}
      {tasks.data && view === "list" && <List tasks={all} open={open} />}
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
      {closing && <CloseTask team={team} machine={name} task={closing} onDone={() => setClosing(null)} />}
      {starting && <StartTask team={team} machine={name} task={starting} onDone={() => setStarting(null)} />}
    </>
  );
}

interface TaskControls {
  steer: boolean;
  open: (id: number) => void;
  start: (t: Task) => void;
  close: (t: Task) => void;
  release: (t: Task) => void;
}

/** The actions a task offers an editor, as its state allows. */
function Actions({ t, controls }: { t: Task; controls: TaskControls }) {
  if (!controls.steer || t.status !== "open") return null;
  const label = `task #${t.id}`;
  return (
    <span className="task-actions">
      {t.state === "ready" && (
        <button type="button" className="small" aria-label={`Start a thread on ${label}`} onClick={() => controls.start(t)}>
          Start
        </button>
      )}
      {(t.state === "claimed" || t.state === "stale") && (
        <button
          type="button"
          className="secondary small"
          aria-label={`Release ${label}`}
          onClick={() => controls.release(t)}
        >
          Release
        </button>
      )}
      <button type="button" className="secondary small" aria-label={`Close ${label}`} onClick={() => controls.close(t)}>
        Close
      </button>
    </span>
  );
}

function Board({ tasks, controls }: { tasks: Task[]; controls: TaskControls }) {
  const shown = tasks.filter((t) => onBoard(t));
  return (
    <div className="task-board">
      {COLUMNS.map((c) => {
        const cards = shown.filter((t) => t.state === c.state);
        return (
          <section key={c.state} className="task-column" aria-labelledby={`column-${c.state}`}>
            <h2 id={`column-${c.state}`} className="small">
              {c.title} <span className="dim">{cards.length}</span>
            </h2>
            {cards.length === 0 ? (
              <p className="dim small">None.</p>
            ) : (
              <ul className="task-cards">
                {cards.map((t) => (
                  <li key={t.id} className="task-card">
                    <button type="button" className="link-button" onClick={() => controls.open(t.id)}>
                      <span className="mono">#{t.id}</span> {t.title}
                    </button>
                    <div className="dim small">
                      {t.unblocks > 0 && <span>unblocks {t.unblocks}</span>}
                      {t.parent != null && <span> · part of #{t.parent}</span>}
                      {t.state === "blocked" && <span> · waits on {numbers(t.open_blockers)}</span>}
                    </div>
                    <Actions t={t} controls={controls} />
                  </li>
                ))}
              </ul>
            )}
          </section>
        );
      })}
    </div>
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

type Order = "age" | "unblocks";

function List({ tasks, open }: { tasks: Task[]; open: (id: number) => void }) {
  const [order, setOrder] = useState<Order>("age");
  const rows = [...tasks].sort((a, b) =>
    order === "age" ? a.created_at_unix - b.created_at_unix || a.id - b.id : b.unblocks - a.unblocks || a.id - b.id,
  );
  return (
    <section className="card" aria-labelledby="task-list">
      <div className="card-head">
        <h2 id="task-list">All tasks</h2>
        <label className="inline-form small">
          Order by{" "}
          <select value={order} onChange={(e) => setOrder(e.target.value as Order)}>
            <option value="age">Oldest first</option>
            <option value="unblocks">Unblocks most</option>
          </select>
        </label>
      </div>
      {rows.length === 0 ? (
        <p className="dim">No tasks yet.</p>
      ) : (
        <TableWrap label="Tasks">
          <table>
            <thead>
              <tr>
                <th scope="col">Task</th>
                <th scope="col">State</th>
                <th scope="col">Unblocks</th>
                <th scope="col">Added</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((t) => (
                <tr key={t.id}>
                  <td>
                    <button type="button" className="link-button" onClick={() => open(t.id)}>
                      <span className="mono">#{t.id}</span> {t.title}
                    </button>
                  </td>
                  <td>
                    <span className="tag">{stateName(t.state)}</span>
                  </td>
                  <td>{t.unblocks}</td>
                  <td title={timestamp(t.created_at_unix)}>{ago(t.created_at_unix)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </TableWrap>
      )}
    </section>
  );
}

function TaskPanel({
  team,
  machine,
  id,
  tasks,
  controls,
  onClose,
}: {
  team: string;
  machine: string;
  id: number;
  tasks: Task[];
  controls: TaskControls;
  onClose: () => void;
}) {
  const task = useTask(team, machine, id);
  const me = useMe();
  const t = task.data;
  const children = tasks.filter((c) => c.parent === id);
  return (
    <Dialog open onClose={onClose} title={t ? `#${t.id} ${t.title}` : `Task #${id}`}>
      {task.error && <ErrorNote error={task.error} what={`task #${id}`} />}
      {task.isPending && <p role="status">Loading the task…</p>}
      {t && (
        <div className="task-panel">
          <p>
            <span className="tag">{stateName(t.state)}</span>
            {t.unblocks > 0 && <span className="dim small"> · unblocks {t.unblocks}</span>}
          </p>
          {t.detail && <p className="task-detail">{t.detail}</p>}
          {t.parent != null && (
            <p className="small">
              Part of{" "}
              <button type="button" className="link-button" onClick={() => controls.open(t.parent as number)}>
                #{t.parent}
              </button>
            </p>
          )}
          {children.length > 0 && (
            <p className="small">
              Parts:{" "}
              {children.map((c, i) => (
                <span key={c.id}>
                  {i > 0 && ", "}
                  <button type="button" className="link-button" onClick={() => controls.open(c.id)}>
                    #{c.id} {c.title}
                  </button>
                </span>
              ))}
            </p>
          )}
          {t.blocked_by.length > 0 && (
            <p className="small">
              Waits on:{" "}
              {t.blocked_by.map((b, i) => (
                <span key={b.id}>
                  {i > 0 && ", "}
                  <button type="button" className="link-button" onClick={() => controls.open(b.id)}>
                    #{b.id}
                  </button>{" "}
                  <span className="dim">({b.status})</span>
                </span>
              ))}
            </p>
          )}
          {t.claimed_by && t.status === "open" && (
            <p className="small">
              Claimed by <Link to={`/threads/${encodeURIComponent(t.claimed_by)}`}>a thread</Link>
              {t.claim_stale && <span className="dim"> that has stopped</span>}
            </p>
          )}
          {t.note && (
            <p className="small">
              <span className="dim">Note:</span> {t.note}
            </p>
          )}
          <Actions t={t} controls={controls} />
          <h3 className="small">History</h3>
          <ol className="task-history">
            {t.events.map((e, i) => (
              <li key={`${e.kind}-${e.at_unix}-${i}`} className="small">
                <span title={timestamp(e.at_unix)}>{ago(e.at_unix)}</span>: {eventText(e)} by{" "}
                <Who e={e} me={me.data?.user.id} />
              </li>
            ))}
          </ol>
        </div>
      )}
    </Dialog>
  );
}

function Who({ e, me }: { e: TaskEvent; me: string | undefined }) {
  if (e.thread) return <Link to={`/threads/${encodeURIComponent(e.thread)}`}>a thread</Link>;
  if (e.user && e.user === me) return <>you</>;
  return <>{e.user_name ?? "a person"}</>;
}

function eventText(e: TaskEvent): string {
  switch (e.kind) {
    case "created":
      return "added";
    case "claimed":
      return e.detail.took_over ? "claimed, taking over a stopped thread's claim" : "claimed";
    case "released":
      return "claim released";
    case "closed":
      return `closed as ${String(e.detail.outcome ?? "closed")}`;
  }
}

function AddTask({ team, machine, tasks }: { team: string; machine: string; tasks: Task[] }) {
  const { add } = useTaskActions(team, machine);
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
      { title: title.trim(), detail, blocked_by: blockers, parent: parent ? Number(parent) : null },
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

function CloseTask({
  team,
  machine,
  task,
  onDone,
}: {
  team: string;
  machine: string;
  task: Task;
  onDone: () => void;
}) {
  const { close } = useTaskActions(team, machine);
  const [outcome, setOutcome] = useState<"done" | "dropped">("done");
  const [note, setNote] = useState("");
  const [tried, setTried] = useState(false);
  const n = note.trim();
  const problem =
    n === ""
      ? outcome === "done"
        ? "Say what verified it."
        : "Say why it was dropped."
      : [...n].length > NOTE_MAX
        ? `A note has at most ${NOTE_MAX.toLocaleString()} characters.`
        : null;
  function submit(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (problem) return;
    close.mutate({ id: task.id, outcome, note: n }, { onSuccess: onDone });
  }
  return (
    <Dialog open onClose={onDone} title={`Close #${task.id} ${task.title}`}>
      <form onSubmit={submit} noValidate>
        <fieldset className="inline-form">
          <legend className="small">Outcome</legend>
          <label>
            <input type="radio" name="outcome" checked={outcome === "done"} onChange={() => setOutcome("done")} /> Done
          </label>{" "}
          <label>
            <input type="radio" name="outcome" checked={outcome === "dropped"} onChange={() => setOutcome("dropped")} />{" "}
            Dropped
          </label>
        </fieldset>
        <Field label="Note" error={tried ? (problem ?? undefined) : undefined} hint="A closed task stays closed.">
          <textarea rows={3} value={note} onChange={(e) => setNote(e.target.value)} />
        </Field>
        {close.error && <ErrorNote error={close.error} what={`task #${task.id}`} />}
        <div className="button-row">
          <button type="submit" disabled={close.isPending}>
            {close.isPending ? "Closing…" : `Close as ${outcome}`}
          </button>
          <button type="button" className="secondary" onClick={onDone}>
            Cancel
          </button>
        </div>
      </form>
    </Dialog>
  );
}

function StartTask({
  team,
  machine,
  task,
  onDone,
}: {
  team: string;
  machine: string;
  task: Task;
  onDone: () => void;
}) {
  const { start } = useTaskActions(team, machine);
  const navigate = useNavigate();
  const [message, setMessage] = useState("");
  const [mode, setMode] = useState<ThreadMode>("ask");
  function submit(e: FormEvent) {
    e.preventDefault();
    start.mutate(
      { id: task.id, message: message.trim() || undefined, mode },
      { onSuccess: (thread) => navigate(`/threads/${encodeURIComponent(thread.id)}`) },
    );
  }
  return (
    <Dialog open onClose={onDone} title={`Start a thread on #${task.id} ${task.title}`}>
      <p className="dim small">
        The thread holds the task from its first moment, and its first message is the task with what its finished
        blockers said.
      </p>
      <form onSubmit={submit} noValidate>
        <Field label="Your words (optional)" hint="Added above the task.">
          <textarea rows={3} value={message} onChange={(e) => setMessage(e.target.value)} />
        </Field>
        <Field
          label="Mode"
          hint={mode === "auto" ? "Work inside the machine runs; anything leaving it asks first." : "Every change asks first."}
        >
          <select value={mode} onChange={(e) => setMode(e.target.value as ThreadMode)}>
            <option value="ask">ask</option>
            <option value="auto">auto</option>
          </select>
        </Field>
        {start.error && <ErrorNote error={start.error} what={`task #${task.id}`} />}
        <div className="button-row">
          <button type="submit" disabled={start.isPending}>
            {start.isPending ? "Starting…" : "Start thread"}
          </button>
          <button type="button" className="secondary" onClick={onDone}>
            Cancel
          </button>
        </div>
      </form>
    </Dialog>
  );
}

function stateName(state: TaskState): string {
  return COLUMNS.find((c) => c.state === state)?.title.toLowerCase() ?? state;
}

function numbers(ids: number[]): string {
  return ids.map((id) => `#${id}`).join(", ");
}
