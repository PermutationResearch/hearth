import { type FormEvent, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { ApiError } from "../api";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { ProviderField } from "../components/ProviderField";
import { TableWrap } from "../components/TableWrap";
import { ago, isWorkdir, WORKDIR_HINT } from "../format";
import {
  useCreateRoutine,
  useCreateThread,
  useMachine,
  useReleaseTask,
  useRemoveWorktree,
  useRoutine,
  useRoutines,
  useTasks,
  useTeammates,
  useThreads,
  useWorktrees,
} from "../queries";
import { can } from "../roles";
import { THREAD_STATE } from "../threads";
import type {
  FiringOutcome,
  Machine,
  Routine,
  RoutineFields,
  RoutineFiring,
  Task,
  Thread,
  ThreadMode,
  Worktree,
} from "../types";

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
      {m && <Routines team={team} m={m} />}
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
                  {t.teammate_handle && <span className="dim small"> · @{t.teammate_handle}'s work</span>}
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
  const [provider, setProvider] = useState("builtin");
  const [mode, setMode] = useState<ThreadMode>("auto");
  const [workdir, setWorkdir] = useState("~");
  const [verify, setVerify] = useState("");
  const [tried, setTried] = useState(false);
  const empty = message.trim() === "";
  const badDir = !isWorkdir(workdir);

  function submit(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (empty || badDir) return;
    create.mutate(
      { message, mode, workdir, ...(provider !== "builtin" ? { provider } : {}), ...(verify.trim() ? { verify: verify.trim() } : {}) },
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
        <ProviderField team={team} machine={m.name} value={provider} onChange={setProvider} />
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
          <Field label="Working directory" error={tried && badDir && WORKDIR_HINT}>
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

const OUTCOME: Record<FiringOutcome, string> = {
  started: "started",
  skipped_busy: "skipped: its last thread was still working",
  skipped_access: "skipped: no access",
  failed: "did not start",
};

/** Scheduled prompts (T-D16): each firing starts a fresh thread as the person
 * the routine runs as. */
function Routines({ team, m }: { team: string; m: Machine }) {
  const routines = useRoutines(team, m.name);
  const mates = useTeammates(team);
  // The teammate living here, whose work a routine can be.
  const mate = mates.data?.find((t) => t.machine === m.name)?.handle;
  const steer = can(m.my_role, "steer");
  const [editing, setEditing] = useState<Routine | "new" | null>(null);
  const [removing, setRemoving] = useState<Routine | null>(null);
  const list = routines.data ?? [];
  if (!steer && list.length === 0 && !routines.error) return null;
  return (
    <section aria-labelledby="routines" className="card" id="routines">
      <div className="card-head">
        <h2 id="routines">Routines</h2>
        {steer && editing == null && (
          <button type="button" className="secondary small" onClick={() => setEditing("new")}>
            New routine
          </button>
        )}
      </div>
      <p className="dim small">
        Scheduled prompts. Each firing starts a fresh thread as the person the routine runs as; a firing while its
        last thread still works is skipped.
      </p>
      {routines.error && <ErrorNote error={routines.error} what="the routines" />}
      {editing === "new" && <NewRoutine team={team} machine={m.name} mate={mate} onDone={() => setEditing(null)} />}
      {editing != null && editing !== "new" && (
        <EditRoutine team={team} machine={m.name} mate={mate} r={editing} onDone={() => setEditing(null)} />
      )}
      {routines.data && list.length === 0 && editing == null && <p className="dim">No routines yet.</p>}
      {list.length > 0 && (
        <ul className="task-list">
          {list.map((r) => (
            <RoutineRow
              key={r.id}
              r={r}
              team={team}
              machine={m.name}
              steer={steer}
              onEdit={() => setEditing(r)}
              onRemove={() => setRemoving(r)}
            />
          ))}
        </ul>
      )}
      {steer && (
        <RemoveRoutineDialog team={team} machine={m.name} r={removing} onClose={() => setRemoving(null)} />
      )}
    </section>
  );
}

function RoutineRow({
  r,
  team,
  machine,
  steer,
  onEdit,
  onRemove,
}: {
  r: Routine;
  team: string;
  machine: string;
  steer: boolean;
  onEdit: () => void;
  onRemove: () => void;
}) {
  const act = useRoutine(team, machine, r.id);
  const navigate = useNavigate();
  const error = act.update.error ?? act.run.error;
  return (
    <li>
      <strong>{r.name}</strong> <span className="mono small">{r.schedule}</span>{" "}
      <span className="dim small">({r.time_zone})</span>{" "}
      <span className="tag">
        {r.enabled && r.next_due_at_unix != null ? `next ${ago(r.next_due_at_unix)}` : "paused"}
      </span>
      <div className="small">{r.message.split("\n")[0]}</div>
      <div className="dim small">
        {r.teammate && (
          <>
            <Link to={`/teammates/${encodeURIComponent(team)}/${encodeURIComponent(r.teammate)}`}>@{r.teammate}</Link>
            's work ·{" "}
          </>
        )}
        Runs as {r.runs_as_email ?? "a former member"} · <LastFiring f={r.last} />
      </div>
      {r.paused_reason && <div className="small">Paused by Hearth: {r.paused_reason}</div>}
      {error && <ErrorNote error={error} what={r.name} />}
      {steer && (
        <div className="inline-form">
          <button
            type="button"
            className="secondary small"
            disabled={act.run.isPending || r.requires_verify_review}
            onClick={() =>
              act.run.mutate(undefined, {
                onSuccess: ({ thread }) => navigate(`/threads/${encodeURIComponent(thread)}`),
              })
            }
          >
            Run now
          </button>
          <button
            type="button"
            className="secondary small"
            disabled={act.update.isPending || r.requires_verify_review}
            onClick={() => act.update.mutate({ enabled: !r.enabled })}
          >
            {r.enabled ? "Pause" : "Resume"}
          </button>
          <button type="button" className="secondary small" onClick={onEdit}>
            Edit…
          </button>
          <button type="button" className="secondary small" onClick={onRemove}>
            Remove…
          </button>
        </div>
      )}
    </li>
  );
}

function LastFiring({ f }: { f: RoutineFiring | null }) {
  if (!f) return <>not fired yet</>;
  if (f.outcome == null) return <>starting a thread…</>;
  const when = ago(f.fired_at_unix);
  if (f.thread) {
    return (
      <>
        last: <Link to={`/threads/${encodeURIComponent(f.thread.id)}`}>{f.thread.title}</Link> (
        {THREAD_STATE[f.thread.state].label.toLowerCase()}), {when}
        {f.manual_by && ` by ${f.manual_by}`}
      </>
    );
  }
  return (
    <>
      last: {OUTCOME[f.outcome]}, {when}
    </>
  );
}

function defaultZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

const BLANK: RoutineFields = {
  name: "",
  schedule: "0 9 * * 1-5",
  time_zone: "UTC",
  message: "",
  mode: "auto",
  workdir: "~",
  verify: "",
  token_budget: 200_000,
};

function NewRoutine({
  team,
  machine,
  mate,
  onDone,
}: {
  team: string;
  machine: string;
  mate?: string;
  onDone: () => void;
}) {
  const create = useCreateRoutine(team, machine);
  return (
    <RoutineForm
      team={team}
      machine={machine}
      title="New routine"
      mate={mate}
      initial={{ ...BLANK, time_zone: defaultZone(), teammate: "" }}
      pending={create.isPending}
      error={create.error}
      submit="Add routine"
      onSubmit={(fields) => create.mutate(fields, { onSuccess: onDone })}
      onCancel={onDone}
    />
  );
}

function EditRoutine({
  team,
  machine,
  mate,
  r,
  onDone,
}: {
  team: string;
  machine: string;
  mate?: string;
  r: Routine;
  onDone: () => void;
}) {
  const { update } = useRoutine(team, machine, r.id);
  const initial: RoutineFields = {
    provider: r.provider === "builtin" ? undefined : r.provider,
    name: r.name,
    schedule: r.schedule,
    time_zone: r.time_zone,
    message: r.message,
    mode: r.mode,
    workdir: r.workdir,
    verify: r.verify ?? "",
    token_budget: r.token_budget,
    teammate: r.teammate ?? "",
  };
  return (
    <RoutineForm
      team={team}
      machine={machine}
      title={`Edit ${r.name}`}
      mate={mate ?? r.teammate ?? undefined}
      initial={initial}
      pending={update.isPending}
      error={update.error}
      submit="Save"
      note={r.requires_verify_review ? "Review the verification command. Saving explicitly accepts it and makes this routine run as you." : "Saving a change to what it does makes it run as you."}
      onSubmit={(fields) => {
        // Only what changed, so an unchanged routine keeps its runner.
        const change = Object.fromEntries(
          (Object.keys(fields) as (keyof RoutineFields)[])
            .filter((k) => fields[k] !== initial[k] || (k === "verify" && r.requires_verify_review))
            .map((k) => [k, fields[k]]),
        );
        if (Object.keys(change).length === 0) return onDone();
        update.mutate(change, { onSuccess: onDone });
      }}
      onCancel={onDone}
    />
  );
}

function RoutineForm({
  team,
  machine,
  title,
  mate,
  initial,
  pending,
  error,
  submit,
  note,
  onSubmit,
  onCancel,
}: {
  team: string;
  machine: string;
  title: string;
  /** The teammate living on this machine, if any. */
  mate?: string;
  initial: RoutineFields;
  pending: boolean;
  error: Error | null;
  submit: string;
  note?: string;
  onSubmit: (fields: RoutineFields) => void;
  onCancel: () => void;
}) {
  const [f, setF] = useState(initial);
  const [tried, setTried] = useState(false);
  const set = <K extends keyof RoutineFields>(k: K, v: RoutineFields[K]) => setF((old) => ({ ...old, [k]: v }));
  const problems = {
    name: f.name.trim() === "" && "Name it.",
    schedule: f.schedule.trim() === "" && "Say when it fires.",
    message: f.message.trim() === "" && "Say what the agent should do.",
    workdir: !isWorkdir(f.workdir) && WORKDIR_HINT,
    token_budget: !(Number.isInteger(f.token_budget) && f.token_budget > 0) && "A whole number of tokens.",
  };
  function go(e: FormEvent) {
    e.preventDefault();
    setTried(true);
    if (Object.values(problems).some(Boolean)) return;
    onSubmit({ ...f, name: f.name.trim(), schedule: f.schedule.trim(), verify: f.verify.trim() });
  }
  return (
    <form onSubmit={go} noValidate aria-label={title} className="routine-form">
      <h3>{title}</h3>
      <div className="row">
        <Field label="Name" error={tried && problems.name}>
          <input value={f.name} onChange={(e) => set("name", e.target.value)} />
        </Field>
        <Field
          label="Schedule"
          error={tried && problems.schedule}
          hint="minute hour day month weekday, e.g. 0 9 * * 1-5, or @daily"
        >
          <input className="mono" value={f.schedule} onChange={(e) => set("schedule", e.target.value)} />
        </Field>
        <Field label="Time zone" hint="e.g. UTC, Europe/Paris">
          <input className="mono" value={f.time_zone} onChange={(e) => set("time_zone", e.target.value)} />
        </Field>
      </div>
      <Field label="Task" error={tried && problems.message}>
        <textarea rows={3} value={f.message} onChange={(e) => set("message", e.target.value)} />
      </Field>
      <ProviderField team={team} machine={machine} value={f.provider ?? "builtin"} onChange={value => set("provider", value)} />
      <div className="row">
        <Field label="Mode">
          <select value={f.mode} onChange={(e) => set("mode", e.target.value as ThreadMode)}>
            <option value="auto">auto</option>
            <option value="ask">ask</option>
          </select>
        </Field>
        <Field label="Working directory" error={tried && problems.workdir}>
          <input className="mono" value={f.workdir} onChange={(e) => set("workdir", e.target.value)} />
        </Field>
        <Field label="Check when done (optional)" hint="a command, e.g. cargo test">
          <input className="mono" value={f.verify} onChange={(e) => set("verify", e.target.value)} />
        </Field>
        <Field label="Token budget per firing" error={tried && problems.token_budget}>
          <input
            inputMode="numeric"
            value={String(f.token_budget)}
            onChange={(e) => set("token_budget", Number(e.target.value.replace(/[^0-9]/g, "")))}
          />
        </Field>
      </div>
      {mate && (
        <label className="inline-form small">
          <input
            type="checkbox"
            checked={f.teammate === mate}
            onChange={(e) => set("teammate", e.target.checked ? mate : "")}
          />{" "}
          As @{mate}'s work: its brief and memory, skipped while it is busy
        </label>
      )}
      {note && <p className="dim small">{note}</p>}
      {error && <ErrorNote error={error} what="the routine" />}
      <div className="button-row">
        <button type="button" className="secondary" onClick={onCancel}>
          Cancel
        </button>
        <button type="submit" disabled={pending}>
          {pending ? "Saving…" : submit}
        </button>
      </div>
    </form>
  );
}

function RemoveRoutineDialog({
  team,
  machine,
  r,
  onClose,
}: {
  team: string;
  machine: string;
  r: Routine | null;
  onClose: () => void;
}) {
  return (
    <Dialog title={`Remove ${r?.name ?? "routine"}`} open={r != null} onClose={onClose}>
      {r && <RemoveRoutineBody team={team} machine={machine} r={r} onClose={onClose} />}
    </Dialog>
  );
}

function RemoveRoutineBody({ team, machine, r, onClose }: { team: string; machine: string; r: Routine; onClose: () => void }) {
  const { remove } = useRoutine(team, machine, r.id);
  return (
    <>
      <p>It stops firing. The threads it started, and its record of firings, stay.</p>
      {remove.error && <ErrorNote error={remove.error} what="the routine" />}
      <div className="dialog-foot">
        <button type="button" className="secondary" onClick={onClose}>
          Cancel
        </button>
        <button
          type="button"
          className="danger"
          disabled={remove.isPending}
          onClick={() => remove.mutate(undefined, { onSuccess: onClose })}
          data-autofocus
        >
          Remove
        </button>
      </div>
    </>
  );
}
