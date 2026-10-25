import { ListChecks } from "lucide-react";
import { ConsolePage } from "../components/ConsolePage";
import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { Board, List, type Pending, PendingDialog, type TaskControls, TaskPanel } from "../components/TaskViews";
import { useMachines, useMe, useTaskActions, useTeamTasks } from "../queries";
import { can } from "../roles";

type View = "board" | "list";

/** A team's tasks across its machines (docs/plans/tasks-surface.md TS-D6):
 * the board and the list of every machine this person holds a role on, with
 * a machine filter. No graph: links never cross machines, and each
 * machine's graph is on its own Tasks page. Actions follow the person's role
 * on each task's machine. */
export function TeamTasks() {
  const { team = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const view: View = params.get("view") === "list" ? "list" : "board";
  const machine = params.get("machine") ?? "";
  const openedMachine = params.get("on");
  const opened = Number(params.get("task")) || null;
  const me = useMe();
  const machines = useMachines(team);
  const tasks = useTeamTasks(team, machine);
  const [pending, setPending] = useState<Pending>(null);
  const { release } = useTaskActions(team);
  const membership = me.data?.teams.find((t) => t.slug === team);
  const roles = new Map((machines.data ?? []).map((m) => [m.name, m.my_role]));
  const withRole = (machines.data ?? []).filter((m) => m.my_role != null);
  const set = (changes: Record<string, string | null>) => {
    const next = new URLSearchParams(params);
    for (const [key, value] of Object.entries(changes)) {
      if (value == null || value === "") next.delete(key);
      else next.set(key, value);
    }
    setParams(next);
  };
  const all = tasks.data?.tasks ?? [];
  const machineOf = (t: { machine?: string | null }) => t.machine ?? "";
  const controls: TaskControls = {
    steer: (t) => can(roles.get(machineOf(t)), "steer"),
    open: (on, id) => set({ task: String(id), on }),
    start: (task) => setPending({ kind: "start", task, machine: machineOf(task) }),
    close: (task) => setPending({ kind: "close", task, machine: machineOf(task) }),
    release: (task) => release.mutate({ machine: machineOf(task), id: task.id }),
    machineOf,
  };
  return (
    <ConsolePage title="Tasks" description="Work across your machines, from queued to complete." icon={ListChecks} area={membership?.name ?? team}>
      <p className="dim">
        Open tasks, and those closed in the last 7 days, on every machine you hold a role on. Add tasks, and see what
        blocks what, on a machine's own Tasks page.
      </p>
      {tasks.error && <ErrorNote error={tasks.error} what={`team ${team}'s tasks`} />}
      {machines.error && <ErrorNote error={machines.error} what={`team ${team}'s machines`} />}
      {release.error && <ErrorNote error={release.error} what="the claim" />}
      <div className="team-tasks-bar">
        <div className="view-tabs" role="tablist" aria-label="Show the tasks as">
          {(["board", "list"] as const).map((v) => (
            <button
              key={v}
              type="button"
              role="tab"
              aria-selected={view === v}
              className={view === v ? "" : "secondary"}
              onClick={() => set({ view: v === "board" ? null : v })}
            >
              {v === "board" ? "Board" : "List"}
            </button>
          ))}
        </div>
        <label className="inline-form small">
          Machine{" "}
          <select value={machine} onChange={(e) => set({ machine: e.target.value })}>
            <option value="">All machines</option>
            {withRole.map((m) => (
              <option key={m.name} value={m.name}>
                {m.name}
              </option>
            ))}
          </select>
        </label>
        {machine && (
          <Link to={`/machines/${encodeURIComponent(team)}/${encodeURIComponent(machine)}/tasks`} className="small">
            Open {machine}'s Tasks page
          </Link>
        )}
      </div>
      {tasks.data?.truncated && (
        <p className="small state-warn" role="note">
          Only the first {all.length} tasks are shown. Pick a machine to see the rest.
        </p>
      )}
      {tasks.isPending && <p role="status">Loading tasks…</p>}
      {tasks.data && all.length === 0 && (
        <p className="dim">{withRole.length === 0 ? "You hold no role on a machine of this team." : "No tasks."}</p>
      )}
      {tasks.data && all.length > 0 && view === "board" && <Board tasks={all} controls={controls} showMachine />}
      {tasks.data && all.length > 0 && view === "list" && <List tasks={all} controls={controls} showMachine />}
      {opened != null && openedMachine && (
        <TaskPanel
          team={team}
          machine={openedMachine}
          id={opened}
          tasks={all}
          controls={controls}
          onClose={() => set({ task: null, on: null })}
        />
      )}
      <PendingDialog team={team} pending={pending} onDone={() => setPending(null)} />
    </ConsolePage>
  );
}
