import { type FormEvent, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { ApiError } from "../api";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { TableWrap } from "../components/TableWrap";
import { ago } from "../format";
import {
  useCreateThread,
  useMachine,
  useReleaseTask,
  useRemoveWorktree,
  useTasks,
  useThreads,
  useWorktrees,
} from "../queries";
import { can } from "../roles";
import { THREAD_STATE } from "../threads";
import type { Machine, Task, Thread, ThreadMode, Worktree } from "../types";

/** A machine's agent: its threads, a form to start one, and the machine's
 * task graph as a plain list. */
export function MachineThreads() {
  const { team = "", name = "" } = useParams();
  const machine = useMachine(team, name);
  const threads = useThreads(team, name);
  const m = machine.data;
  return (
    <>
      <p className="crumbs">
        <Link to={`/machines/${encodeURIComponent(team)}`}>Machines</Link> <span aria-hidden="true">/</span>{" "}
        <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(name)}`} className="mono">
          {name}
        </Link>{" "}
        <span aria-hidden="true">/</span> Threads
      </p>
      <div className="page-head">
        <div>
          <h1>Threads</h1>
          <p className="sub">
            The agent works in <span className="mono">{name}</span> as the person who started the thread.
          </p>
        </div>
      </div>
      {machine.error && <ErrorNote error={machine.error} what={`${team}/${name}`} />}
      {m && can(m.my_role, "steer") && <NewThreadForm team={team} m={m} />}
      <section aria-labelledby="threads-list" className="card">
        <h2 id="threads-list">Threads on this machine</h2>
        {threads.error && <ErrorNote error={threads.error} what="the threads" />}
        {threads.isPending && <p role="status">Loading…</p>}
        {threads.data && threads.data.length === 0 && <p className="dim">No threads yet.</p>}
        {threads.data && threads.data.length > 0 && <ThreadTable threads={threads.data} />}
      </section>
      {m && <Worktrees team={team} m={m} />}
      {m && <Tasks team={team} m={m} />}
    </>
  );
}

function ThreadTable({ threads }: { threads: Thread[] }) {
  const byId = new Map(threads.map((t) => [t.id, t]));
  return (
    <TableWrap label="Threads">
      <table>
        <thead>
          <tr>
            <th scope="col">Thread</th>
            <th scope="col">State</th>
            <th scope="col">Mode</th>
            <th scope="col">Tokens</th>
            <th scope="col">Updated</th>
          </tr>
        </thead>
        <tbody>
          {threads.map((t) => {
            const parent = t.parent_thread_id ? byId.get(t.parent_thread_id) : undefined;
            const s = THREAD_STATE[t.state];
            return (
              <tr key={t.id}>
                <td>
                  <Link to={`/threads/${encodeURIComponent(t.id)}`}>{t.title}</Link>
                  {t.parent_thread_id && (
                    <span className="dim small"> · subagent of {parent ? parent.title : "another thread"}</span>
                  )}
                </td>
                <td>
                  <span className={`badge badge-${s.tone}`}>
                    <span className="dot" aria-hidden="true" />
                    {s.label}
                  </span>
                </td>
                <td>{t.mode}</td>
                <td className="nowrap">
                  {t.tokens_used.toLocaleString()}
                  {t.token_budget != null && <span className="dim"> / {t.token_budget.toLocaleString()}</span>}
                </td>
                <td className="nowrap">{ago(t.updated_at_unix)}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </TableWrap>
  );
}

function NewThreadForm({ team, m }: { team: string; m: Machine }) {
  const create = useCreateThread(team, m.name);
  const navigate = useNavigate();
  const [message, setMessage] = useState("");
  const [mode, setMode] = useState<ThreadMode>("auto");
  const [workdir, setWorkdir] = useState("/root");
  const [verify, setVerify] = useState("");
  const [tried, setTried] = useState(false);
  const empty = message.trim() === "";
  const badDir = !workdir.startsWith("/");

  function submit(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (empty || badDir) return;
    create.mutate(
      { message, mode, workdir, ...(verify.trim() ? { verify: verify.trim() } : {}) },
      { onSuccess: (t) => navigate(`/threads/${encodeURIComponent(t.id)}`) },
    );
  }

  return (
    <section aria-labelledby="new-thread" className="card">
      <h2 id="new-thread">Start a thread</h2>
      <form onSubmit={submit} noValidate>
        <Field label="Task" error={tried && empty && "Say what the agent should do."}>
          <textarea rows={4} value={message} onChange={(e) => setMessage(e.target.value)} />
        </Field>
        <div className="row">
          <Field
            label="Mode"
            hint={mode === "auto" ? "Work inside the machine runs; anything leaving it asks first." : "Every change asks first."}
          >
            <select value={mode} onChange={(e) => setMode(e.target.value as ThreadMode)}>
              <option value="auto">auto</option>
              <option value="ask">ask</option>
            </select>
          </Field>
          <Field label="Working directory" error={tried && badDir && "Use an absolute path."}>
            <input className="mono" value={workdir} onChange={(e) => setWorkdir(e.target.value)} />
          </Field>
          <Field label="Check when done (optional)" hint="a command, e.g. cargo test">
            <input className="mono" value={verify} onChange={(e) => setVerify(e.target.value)} />
          </Field>
        </div>
        {create.error && <ErrorNote error={create.error} what="the new thread" />}
        <div className="button-row">
          <button type="submit" disabled={create.isPending}>
            {create.isPending ? "Starting…" : "Start"}
          </button>
        </div>
      </form>
    </section>
  );
}

function Tasks({ team, m }: { team: string; m: Machine }) {
  const [all, setAll] = useState(false);
  const tasks = useTasks(team, m.name, all);
  const release = useReleaseTask(team, m.name);
  const steer = can(m.my_role, "steer");
  return (
    <section aria-labelledby="tasks" className="card">
      <div className="card-head">
        <h2 id="tasks">Tasks</h2>
        <label className="inline-form small">
          <input type="checkbox" checked={all} onChange={(e) => setAll(e.target.checked)} /> Show closed tasks
        </label>
      </div>
      <p className="dim small">The machine's task graph, shared by every thread on it. Agents add and close tasks.</p>
      {tasks.error && <ErrorNote error={tasks.error} what="the tasks" />}
      {release.error && <ErrorNote error={release.error} what="the task" />}
      {tasks.data && tasks.data.length === 0 && <p className="dim">{all ? "No tasks." : "No open tasks."}</p>}
      {tasks.data && tasks.data.length > 0 && (
        <ul className="task-list">
          {tasks.data.map((t) => (
            <TaskRow key={t.id} t={t} steer={steer} onRelease={() => release.mutate(t.id)} />
          ))}
        </ul>
      )}
    </section>
  );
}

function TaskRow({ t, steer, onRelease }: { t: Task; steer: boolean; onRelease: () => void }) {
  const status =
    t.status !== "open" ? t.status : t.ready ? "ready" : `blocked by ${t.open_blockers.map((b) => `#${b}`).join(", ")}`;
  return (
    <li>
      <span className="mono">#{t.id}</span> {t.title} <span className="tag">{status}</span>
      {t.parent != null && <span className="dim small"> · part of #{t.parent}</span>}
      {t.claimed_by && t.status === "open" && (
        <span className="small">
          {" "}
          · claimed by <Link to={`/threads/${encodeURIComponent(t.claimed_by)}`}>a thread</Link>
          {t.claim_stale && <span className="dim"> (stale)</span>}
          {steer && (
            <>
              {" "}
              <button type="button" className="secondary small" onClick={onRelease}>
                Release
              </button>
            </>
          )}
        </span>
      )}
      {t.note && <div className="dim small">{t.note}</div>}
    </li>
  );
}

/** The git worktrees subagents work in. Removing one keeps its branch and
 * commits; uncommitted changes are discarded only after a second, explicit
 * confirmation. */
function Worktrees({ team, m }: { team: string; m: Machine }) {
  const trees = useWorktrees(team, m.name);
  const [removing, setRemoving] = useState<Worktree | null>(null);
  if (!trees.data?.length && !trees.error) return null;
  return (
    <section aria-labelledby="worktrees" className="card">
      <h2 id="worktrees">Worktrees</h2>
      <p className="dim small">
        Subagents' own checkouts. The counts come from each thread's latest snapshot of its changes.
      </p>
      {trees.error && <ErrorNote error={trees.error} what="the worktrees" />}
      <ul className="task-list">
        {(trees.data ?? []).map((w) => (
          <li key={w.id}>
            <span className="mono">{w.branch}</span>{" "}
            <span className="dim small">
              for <Link to={`/threads/${encodeURIComponent(w.thread)}`}>{w.thread_title}</Link> ·{" "}
              {w.uncommitted == null
                ? "not checked yet"
                : `${w.commits ?? 0} commit${w.commits === 1 ? "" : "s"}, ${w.uncommitted} file${w.uncommitted === 1 ? "" : "s"} not committed`}
              {w.checked_at_unix != null && ` (as of ${ago(w.checked_at_unix)})`}
            </span>
            <div className="mono small dim">{w.path}</div>
            {can(m.my_role, "steer") && (
              <button type="button" className="secondary small" onClick={() => setRemoving(w)}>
                Remove…
              </button>
            )}
          </li>
        ))}
      </ul>
      {can(m.my_role, "steer") && (
        <RemoveWorktreeDialog team={team} machine={m.name} tree={removing} onClose={() => setRemoving(null)} />
      )}
    </section>
  );
}

function RemoveWorktreeDialog({
  team,
  machine,
  tree,
  onClose,
}: {
  team: string;
  machine: string;
  tree: Worktree | null;
  onClose: () => void;
}) {
  const remove = useRemoveWorktree(team, machine);
  // The server says when uncommitted changes would be lost; then the person
  // confirms that too.
  const dirty = remove.error instanceof ApiError && remove.error.status === 409 && /uncommitted/.test(remove.error.message);
  function close() {
    remove.reset();
    onClose();
  }
  function go(force: boolean) {
    if (tree) remove.mutate({ id: tree.id, force }, { onSuccess: close });
  }
  return (
    <Dialog title={`Remove ${tree?.branch ?? "worktree"}`} open={tree != null} onClose={close}>
      <p>
        The checkout at <span className="mono">{tree?.path}</span> goes away. The branch and its commits stay in the
        repository.
      </p>
      {dirty ? (
        <p className="error" role="alert">
          It has uncommitted changes. Removing it now discards them.
        </p>
      ) : (
        remove.error && <ErrorNote error={remove.error} what="the worktree" />
      )}
      <div className="dialog-foot">
        <button type="button" className="secondary" onClick={close}>
          Cancel
        </button>
        {dirty ? (
          <button type="button" className="danger" disabled={remove.isPending} onClick={() => go(true)}>
            Discard changes and remove
          </button>
        ) : (
          <button type="button" disabled={remove.isPending} onClick={() => go(false)} data-autofocus>
            Remove
          </button>
        )}
      </div>
    </Dialog>
  );
}
