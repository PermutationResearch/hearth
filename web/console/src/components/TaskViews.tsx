import { type FormEvent, useState } from "react";
import { Link, useNavigate } from "react-router";
import { ago, timestamp } from "../format";
import { useMe, useTask, useTaskActions } from "../queries";
import type { Task, TaskEvent, TaskState, ThreadMode } from "../types";
import { Dialog } from "./Dialog";
import { ErrorNote } from "./ErrorNote";
import { Field } from "./Field";
import { TableWrap } from "./TableWrap";
import { TaskEvidence } from "./TaskEvidence";

// The views of tasks a machine's page and a team's page share
// (docs/plans/tasks-surface.md TS-D5, TS-D6): the board, the list, a task's
// dialog, and the close and start dialogs. Every action names the task's
// machine, since the routes are per machine.

/** The server's limit on a closing note (migration 9). */
export const NOTE_MAX = 2000;

const WEEK = 7 * 24 * 60 * 60;

/** The board's columns, from the states the server computes. */
export const COLUMNS: { state: TaskState; title: string }[] = [
  { state: "ready", title: "Ready" },
  { state: "claimed", title: "In progress" },
  { state: "stale", title: "Needs attention" },
  { state: "blocked", title: "Blocked" },
  { state: "done", title: "Done" },
  { state: "dropped", title: "Dropped" },
];

/** On the board: every open task, and tasks closed in the last 7 days. */
export function onBoard(t: Task, now = Date.now() / 1000): boolean {
  return t.status === "open" || (t.closed_at_unix ?? 0) > now - WEEK;
}

export interface TaskControls {
  /** Whether this person may change tasks on the task's machine. */
  steer: (t: Task) => boolean;
  /** Open a task's dialog. */
  open: (machine: string, id: number) => void;
  start: (t: Task) => void;
  close: (t: Task) => void;
  release: (t: Task) => void;
  /** The machine a task is on: its own name in a team's list, else the page's. */
  machineOf: (t: Task) => string;
}

/** The actions a task offers an editor, as its state allows. */
export function Actions({ t, controls }: { t: Task; controls: TaskControls }) {
  if (!controls.steer(t) || t.status !== "open") return null;
  if (t.fleet) return <Link to={`/threads/${encodeURIComponent(t.fleet.coordinator)}`}>{t.state === "stale" ? "Review fleet work" : "Fleet work"}</Link>;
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

/** Tasks in columns by state; with `showMachine`, each card names its machine. */
export function Board({
  tasks,
  controls,
  showMachine = false,
}: {
  tasks: Task[];
  controls: TaskControls;
  showMachine?: boolean;
}) {
  const [empty, setEmpty] = useState(false);
  const shown = tasks.filter((t) => onBoard(t));
  return (
    <>
    <label className="inline-form small task-board-options"><input type="checkbox" checked={empty} onChange={e => setEmpty(e.target.checked)} /> Show empty columns</label>
    {shown.length === 0 && <p className="dim">No active or recently finished tasks. Use List to review older work.</p>}
    <div className="task-board">
      {COLUMNS.map((c) => {
        const cards = shown.filter((t) => t.state === c.state);
        if (!empty && cards.length === 0) return null;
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
                    <button
                      type="button"
                      className="link-button task-title"
                      onClick={() => controls.open(controls.machineOf(t), t.id)}
                    >
                      <span className="mono task-number">#{t.id}</span> <span>{t.title}</span>
                    </button>
                    <div className="dim small">
                      {showMachine && <span className="mono">{controls.machineOf(t)}</span>}
                      {t.unblocks > 0 && <span> · unblocks {t.unblocks}</span>}
                      {t.parent != null && <span> · part of #{t.parent}</span>}
                      {t.state === "blocked" && <span> · waits on {numbers(t.open_blockers)}</span>}
                    </div>
                    {t.state === "stale" && <p className="small dim task-attention">The previous thread stopped before finishing this task.</p>}
                    <Actions t={t} controls={controls} />
                  </li>
                ))}
              </ul>
            )}
          </section>
        );
      })}
    </div>
    </>
  );
}

type Order = "age" | "unblocks";

/** Every task, by age or by how much it unblocks. */
export function List({
  tasks,
  controls,
  showMachine = false,
}: {
  tasks: Task[];
  controls: TaskControls;
  showMachine?: boolean;
}) {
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
                {showMachine && <th scope="col">Machine</th>}
                <th scope="col">State</th>
                <th scope="col">Unblocks</th>
                <th scope="col">Added</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((t) => (
                <tr key={t.id}>
                  <td>
                    <button
                      type="button"
                      className="link-button task-title"
                      onClick={() => controls.open(controls.machineOf(t), t.id)}
                    >
                      <span className="mono task-number">#{t.id}</span> <span>{t.title}</span>
                    </button>
                  </td>
                  {showMachine && <td className="mono">{controls.machineOf(t)}</td>}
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

/** A task with its links and history, from the task's own machine. */
export function TaskPanel({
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
  const open = (other: number) => controls.open(machine, other);
  const children = tasks.filter((c) => c.parent === id && controls.machineOf(c) === machine);
  return (
    <Dialog open onClose={onClose} title={t ? `#${t.id} ${t.title}` : `Task #${id}`}>
      {task.error && <ErrorNote error={task.error} what={`task #${id}`} />}
      {task.isPending && <p role="status">Loading the task…</p>}
      {t && (
        <div className="task-panel">
          <p>
            <span className="tag">{stateName(t.state)}</span>
            {t.unblocks > 0 && <span className="dim small"> · unblocks {t.unblocks}</span>}
            <span className="dim small mono"> · {machine}</span>
          </p>
          {t.detail && <p className="task-detail">{t.detail}</p>}
          {t.parent != null && (
            <p className="small">
              Part of{" "}
              <button type="button" className="link-button" onClick={() => open(t.parent as number)}>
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
                  <button type="button" className="link-button" onClick={() => open(c.id)}>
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
                  <button type="button" className="link-button" onClick={() => open(b.id)}>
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
          <Actions t={{ ...t, machine }} controls={controls} />
          {(t.review_feedback?.length ?? 0) > 0 && <section aria-label="Task review feedback">
            <h3 className="small">Recent review feedback</h3>
            <ul className="task-history">{t.review_feedback?.map(link => <li key={link.comment_id} className="small">
              <Link to={`/threads/${encodeURIComponent(link.thread_id)}?changes=1&review=1`}>{link.thread_title}</Link>
              {" · "}{link.path ?? "source unavailable"}{" · "}{link.status}{" · "}{link.placement}
            </li>)}</ul>
            {t.review_feedback?.some(link => link.truncated) && <p className="dim small">Showing the latest 100 review links.</p>}
          </section>}
          {t.evidence ? <TaskEvidence taskId={t.id} items={t.evidence} /> : <p className="dim small">Task evidence is unavailable.</p>}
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
    case "evidence_linked":
      return "linked evidence";
    case "claimed":
      return e.detail.took_over ? "claimed, taking over a stopped thread's claim" : "claimed";
    case "released":
      return "claim released";
    case "closed":
      return `closed as ${String(e.detail.outcome ?? "closed")}`;
  }
}

/** Close a task as done or dropped, with the note the server requires. */
export function CloseTask({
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
  const { close } = useTaskActions(team);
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
    close.mutate({ machine, id: task.id, outcome, note: n }, { onSuccess: onDone });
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

/** Start a thread on a ready task (TS-D2), then open it. */
export function StartTask({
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
  const { start } = useTaskActions(team);
  const navigate = useNavigate();
  const [message, setMessage] = useState("");
  const [mode, setMode] = useState<ThreadMode>("ask");
  function submit(e: FormEvent) {
    e.preventDefault();
    start.mutate(
      { machine, id: task.id, message: message.trim() || undefined, mode },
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
          hint={mode === "auto" ? "Work inside the machine runs; anything leaving it asks first." : "Every change asks first, except reads and task updates."}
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

/** A task being closed or started, and the machine it is on. */
export type Pending = { kind: "close" | "start"; task: Task; machine: string } | null;

/** The close or start dialog for the task a person picked. */
export function PendingDialog({ team, pending, onDone }: { team: string; pending: Pending; onDone: () => void }) {
  if (!pending) return null;
  return pending.kind === "close" ? (
    <CloseTask team={team} machine={pending.machine} task={pending.task} onDone={onDone} />
  ) : (
    <StartTask team={team} machine={pending.machine} task={pending.task} onDone={onDone} />
  );
}

export function stateName(state: TaskState): string {
  return COLUMNS.find((c) => c.state === state)?.title.toLowerCase() ?? state;
}

function numbers(ids: number[]): string {
  return ids.map((id) => `#${id}`).join(", ");
}
