import { type FormEvent, useState } from "react";
import { ArrowUpRight, Plus, Search } from "lucide-react";
import { Link, useNavigate, useParams } from "react-router";
import { ApiError } from "../api";
import { Dialog } from "../components/Dialog";
import { ErrorNote } from "../components/ErrorNote";
import { Field } from "../components/Field";
import { ProviderField } from "../components/ProviderField";
import { ago, isWorkdir, WORKDIR_HINT } from "../format";
import {
  useCreateRoutine,
  useCreateThread,
  useMachine,
  useLandWorktree,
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
import { Loops } from "./MachineLoops";
import type {
  FiringOutcome,
  Machine,
  Routine,
  RoutineFields,
  RoutineFiring,
  Thread,
  ThreadMode,
  WakeCheck,
  Worktree,
} from "../types";

/** A machine's agent: its threads, a form to start one, its routines, loops
 * and worktrees, and how many tasks it has open. */
export function MachineThreads() {
  const { team = "", name = "" } = useParams();
  const machine = useMachine(team, name);
  const threads = useThreads(team, name);
  const m = machine.data;
  const [creating, setCreating] = useState(false);
  return (
    <>
      <p className="crumbs">
        <Link to={`/machines/${encodeURIComponent(team)}`}>Machines</Link> <span aria-hidden="true">/</span>{" "}
        <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(name)}`} className="mono">
          {name}
        </Link>{" "}
        <span aria-hidden="true">/</span> Threads
      </p>
      <header className="machine-threads-head">
        <div><p className="machine-threads-eyebrow">{team} / {name}</p><h1>Threads</h1><p className="sub">Work and conversations on this machine.</p></div>
        {m && can(m.my_role, "steer") && <button type="button" className="machine-new-thread" aria-expanded={creating} aria-controls="new-thread-form" onClick={() => setCreating(value => !value)}><Plus size={15} aria-hidden="true" />{creating ? "Close" : "New thread"}</button>}
      </header>
      {machine.error && <ErrorNote error={machine.error} what={`${team}/${name}`} />}
      {m && can(m.my_role, "steer") && <NewThreadForm team={team} m={m} open={creating} />}
      <section aria-labelledby="threads-list" className="machine-threads-list">
        <div className="machine-threads-list-head"><div><h2 id="threads-list">Threads on this machine</h2><p>Find work, check its status, and pick up where you left off.</p></div>{threads.data && <span className="machine-thread-total">{threads.data.length} total</span>}</div>
        {threads.error && <ErrorNote error={threads.error} what="the threads" />}
        {threads.isPending && <p role="status" className="machine-threads-message">Loading threads…</p>}
        {threads.data && <ThreadTable threads={threads.data} />}
      </section>
      {m && <Routines team={team} m={m} />}
      {m && <Loops team={team} m={m} />}
      {m && <Worktrees team={team} m={m} />}
      {m && <Tasks team={team} m={m} />}
    </>
  );
}

type ThreadFilter = "all" | "working" | "attention" | "idle" | "finished";
const FILTERS: { id: ThreadFilter; label: string }[] = [
  { id: "all", label: "All" }, { id: "working", label: "Working" },
  { id: "attention", label: "Needs attention" }, { id: "idle", label: "Idle" },
  { id: "finished", label: "Stopped or failed" },
];
function threadMatchesFilter(t: Thread, filter: ThreadFilter) {
  if (filter === "all") return true;
  if (filter === "working") return t.state === "running";
  if (filter === "attention") return ["waiting_approval", "waiting_budget", "paused_access"].includes(t.state);
  if (filter === "idle") return t.state === "idle";
  return t.state === "stopped" || t.state === "failed";
}
function ThreadTable({ threads }: { threads: Thread[] }) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<ThreadFilter>("all");
  const search = query.trim().toLocaleLowerCase();
  const byId = new Map(threads.map(t => [t.id, t]));
  const visible = threads.filter(t => threadMatchesFilter(t, filter) && [t.title, t.teammate_handle, t.workdir].some(value => value?.toLocaleLowerCase().includes(search)))
    .slice().sort((a, b) => b.updated_at_unix - a.updated_at_unix);
  return <>
    <div className="machine-threads-toolbar">
      <label className="machine-threads-search"><Search size={15} aria-hidden="true" /><span className="visually-hidden">Search threads</span><input type="search" placeholder="Search threads…" value={query} onChange={event => setQuery(event.target.value)} /></label>
      <div className="machine-threads-filters" role="group" aria-label="Filter threads by status">
        {FILTERS.map(item => <button key={item.id} type="button" aria-pressed={filter === item.id} onClick={() => setFilter(item.id)}>{item.label}<span>{threads.filter(t => threadMatchesFilter(t, item.id)).length}</span></button>)}
      </div>
    </div>
    {threads.length === 0 ? <p className="machine-threads-empty">No threads yet. Start one when you’re ready.</p> : visible.length === 0 ? <p className="machine-threads-empty">No threads match these filters.</p> :
      <ul className="machine-thread-rows" aria-label="Threads">
        {visible.map(t => {
          const parent = t.parent_thread_id ? byId.get(t.parent_thread_id) : undefined;
          const state = THREAD_STATE[t.state];
          return <li key={t.id} className="machine-thread-row">
            <div className="machine-thread-main"><Link to={`/threads/${encodeURIComponent(t.id)}`} title={t.title}>{t.title}</Link>
              <div className="machine-thread-details"><span>{t.mode === "ask" ? "Ask" : "Auto"}</span>{t.teammate_handle && <span>@{t.teammate_handle}</span>}{t.parent_thread_id && <span>Subagent of {parent?.title ?? "another thread"}</span>}</div>
            </div>
            <span className={`badge badge-${state.tone}`}><span className="dot" aria-hidden="true" />{state.label}</span>
            <span className="machine-thread-tokens">{t.tokens_used.toLocaleString()}{t.token_budget != null && ` / ${t.token_budget.toLocaleString()}`} <span>tokens</span></span>
            <span className="machine-thread-updated">{ago(t.updated_at_unix)}</span>
            <Link className="machine-thread-open" to={`/threads/${encodeURIComponent(t.id)}`} aria-label={`Open ${t.title}`}><ArrowUpRight size={15} aria-hidden="true" /></Link>
          </li>;
        })}
      </ul>}
  </>;
}

function NewThreadForm({ team, m, open }: { team: string; m: Machine; open: boolean }) {
  const create = useCreateThread(team, m.name);
  const navigate = useNavigate();
  const [message, setMessage] = useState("");
  const [provider, setProvider] = useState("builtin");
  const [mode, setMode] = useState<ThreadMode>("ask");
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
    <section id="new-thread-form" aria-labelledby="new-thread" className="card machine-thread-create" hidden={!open}>
      <h2 id="new-thread">Start a thread</h2>
      <form onSubmit={submit} noValidate>
        <Field label="Task" error={tried && empty && "Say what the agent should do."}>
          <textarea rows={4} value={message} onChange={(e) => setMessage(e.target.value)} />
        </Field>
        <ProviderField team={team} machine={m.name} value={provider} onChange={setProvider} />
        <div className="row">
          <Field
            label="Mode"
            hint={mode === "auto" ? "Work inside the machine runs; anything leaving it asks first." : "Every change asks first, except reads and task updates."}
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

/** How many tasks the machine has open, with the way to its Tasks page
 * (docs/plans/tasks-surface.md TS-D5). */
function Tasks({ team, m }: { team: string; m: Machine }) {
  const tasks = useTasks(team, m.name, false);
  const open = tasks.data?.length ?? 0;
  const ready = tasks.data?.filter((t) => t.state === "ready").length ?? 0;
  return (
    <section aria-labelledby="tasks" className="card">
      <div className="card-head">
        <h2 id="tasks">Tasks</h2>
        <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(m.name)}/tasks`}>Open the board</Link>
      </div>
      {tasks.error && <ErrorNote error={tasks.error} what="the tasks" />}
      {tasks.data && (
        <p className="dim">
          {open === 0 ? "No open tasks." : `${open} open, ${ready} ready.`} The task graph is shared by every thread on
          this machine.
        </p>
      )}
    </section>
  );
}

/** The git worktrees subagents work in. Removing one keeps its branch and
 * commits; uncommitted changes are discarded only after a second, explicit
 * confirmation. */
function Worktrees({ team, m }: { team: string; m: Machine }) {
  const trees = useWorktrees(team, m.name);
  const [removing, setRemoving] = useState<Worktree | null>(null);
  const [landing, setLanding] = useState<Worktree | null>(null);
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
                : `${(w.commits_truncated ?? (w.commits === 50)) ? "at least " : ""}${w.commits ?? 0} commit${w.commits === 1 ? "" : "s"}, ${(w.status_truncated ?? (w.uncommitted === 500)) ? "at least " : ""}${w.uncommitted} file${w.uncommitted === 1 ? "" : "s"} not committed`}
              {w.checked_at_unix != null && ` (as of ${ago(w.checked_at_unix)})`}
            </span>
            <div className="mono small dim">{w.path}</div>
            <LandingState tree={w} />
            {can(m.my_role, "steer") && w.target_ref && (
              <button type="button" className="secondary small" onClick={() => setLanding(w)}>
                Land…
              </button>
            )}{" "}
            {can(m.my_role, "steer") && (
              <button type="button" className="secondary small" onClick={() => setRemoving(w)}>
                Remove…
              </button>
            )}
          </li>
        ))}
      </ul>
      {can(m.my_role, "steer") && (
        <>
          <RemoveWorktreeDialog team={team} machine={m.name} tree={removing} onClose={() => setRemoving(null)} />
          {landing && <LandWorktreeDialog team={team} machine={m.name} tree={landing} onClose={() => setLanding(null)} />}
        </>
      )}
    </section>
  );
}

function LandingState({ tree }: { tree: Worktree }) {
  const landing = tree.landing;
  if (!landing) return null;
  if (landing.state === "published") {
    return <div className="small dim">Landed on {shortRef(tree.target_ref)} as <span className="mono">{landing.commit?.slice(0, 12)}</span></div>;
  }
  if (landing.state === "publishing") {
    return <div className="small" role="status">It may have merged. Both threads stay held until you check the result.</div>;
  }
  if (landing.state === "reserved") return <div className="small dim" role="status">Landing…</div>;
  return <div className="small dim">Last try: {landing.reason ?? "did not finish"}</div>;
}

function shortRef(ref?: string | null) {
  return ref?.replace(/^refs\/heads\//, "") ?? "its branch";
}

/** A person confirms the check, then the branch merges. Code the subagent wrote
 * can run during the check, under this person's account. */
function LandWorktreeDialog({
  team,
  machine,
  tree,
  onClose,
}: {
  team: string;
  machine: string;
  tree: Worktree;
  onClose: () => void;
}) {
  const land = useLandWorktree(team, machine);
  const [check, setCheck] = useState(tree.root_check ?? "");
  const settling = tree.landing?.state === "publishing";
  const target = shortRef(tree.target_ref);
  function close() {
    land.reset();
    onClose();
  }
  return (
    <Dialog title={`Land ${tree.branch}`} open onClose={close}>
      {settling ? (
        <p>The last try lost its connection and may have merged. This looks at {target} and runs nothing.</p>
      ) : (
        <>
          <p>
            Merges its commits into <span className="mono">{target}</span> on this machine. Nothing is pushed. See{" "}
            <Link to={`/threads/${encodeURIComponent(tree.thread)}`}>its changes</Link> first.
          </p>
          <label>
            Check to run first
            <textarea rows={3} className="mono" value={check} onChange={(e) => setCheck(e.target.value)} />
          </label>
          <p className="dim small">
            It runs in a separate copy, under your account, and can run code this subagent wrote. If it fails, nothing lands.
          </p>
        </>
      )}
      {land.error && <ErrorNote error={land.error} what="the landing" />}
      <div className="dialog-foot">
        <button type="button" className="secondary" onClick={close}>
          Cancel
        </button>
        <button
          type="button"
          disabled={land.isPending || (!settling && !check.trim())}
          onClick={() => land.mutate({ id: tree.id, check: settling ? "" : check }, { onSuccess: close })}
          data-autofocus
        >
          {settling ? "Check the result" : land.isPending ? "Landing…" : "Land"}
        </button>
      </div>
    </Dialog>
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
  skipped_quiet: "quiet: nothing new",
  skipped_budget: "skipped: budget spent",
  failed: "did not start",
  uncertain: "start uncertain: reconciliation required",
};

const WAKE_CHECK: Record<WakeCheck, string> = {
  ready_tasks: "ready tasks",
  machine_activity: "machine activity",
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
        last thread still works is skipped, and so is one the routine's wake check finds nothing new for.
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
      {r.wake_check && <span className="tag">wakes on {WAKE_CHECK[r.wake_check]}</span>}
      <div className="small">{r.message.split("\n")[0]}</div>
      <div className="dim small">
        {r.teammate && (
          <>
            <Link to={`/teammates/${encodeURIComponent(team)}/${encodeURIComponent(r.teammate)}`}>@{r.teammate}</Link>
            's work ·{" "}
          </>
        )}
        Runs as {r.runs_as_email ?? "a former member"} ·{" "}
        {r.quiet ? <QuietRun r={r} quiet={r.quiet} /> : <LastFiring f={r.last} />}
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
  const why = (f.outcome === "skipped_budget" || f.outcome === "failed") && f.detail ? ` (${f.detail})` : "";
  return (
    <>
      last: {OUTCOME[f.outcome]}
      {why}, {when}
    </>
  );
}

/** A run of quiet skips as one line, with the last firing that started a
 * thread still in view. */
function QuietRun({ r, quiet }: { r: Routine; quiet: NonNullable<Routine["quiet"]> }) {
  const started = r.last_started?.thread;
  return (
    <>
      quiet ×{quiet.count} since {ago(quiet.since_unix)}
      {r.last?.detail && ` (${r.last.detail})`}
      {started && (
        <>
          {" "}
          · last ran: <Link to={`/threads/${encodeURIComponent(started.id)}`}>{started.title}</Link>
        </>
      )}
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
  wake_check: "",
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
    wake_check: r.wake_check ?? "",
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
      <Field
        label="Wake check"
        hint="Read before each scheduled firing. When it finds nothing new, the firing is skipped with no model call."
      >
        <select value={f.wake_check ?? ""} onChange={(e) => set("wake_check", e.target.value as WakeCheck | "")}>
          <option value="">none: every firing starts a thread</option>
          <option value="ready_tasks">ready tasks on this machine</option>
          <option value="machine_activity">activity on this machine since the last check</option>
        </select>
      </Field>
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
