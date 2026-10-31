import { useState } from "react";
import { Plus, Server } from "lucide-react";
import { Link, useParams } from "react-router";
import { ErrorNote } from "../components/ErrorNote";
import { ConsolePage } from "../components/ConsolePage";
import { MachineCard } from "../components/MachineCard";
import { MachineMap } from "../components/MachineMap";
import { useMachineUsage, useMachines, useMe, useTeamThreads } from "../queries";
import type { Machine } from "../types";
import { CreateMachineDialog } from "./CreateMachineDialog";

export function MachinesList() {
  const { team = "" } = useParams();
  const me = useMe();
  const machines = useMachines(team);
  const usage = useMachineUsage(team);
  const threads = useTeamThreads(team);
  const usageOf = new Map(usage.data?.map((u) => [u.machine, u]));
  const allThreads = threads.data ?? [];
  const otherBuild = usage.data?.filter((u) => u.host_build === "different").length ?? 0;
  const [creating, setCreating] = useState(false);
  const membership = me.data?.teams.find((t) => t.slug === team);
  const list = machines.data ?? [];
  const running = list.filter((m) => m.state === "running").length;
  const working = allThreads.filter((t) => t.state === "running").length;

  // From the map: bring the machine's card into view and mark it for a moment.
  const select = (m: Machine) => {
    const card = document.getElementById(`machine-card-${m.id}`);
    if (!card) return;
    const still = typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    card.scrollIntoView?.({ behavior: still ? "auto" : "smooth", block: "center" });
    card.classList.add("flash");
    setTimeout(() => card.classList.remove("flash"), 1200);
  };

  return (
    <ConsolePage title="Machines" description="Persistent environments for your code and agents." icon={Server} area={membership?.name ?? team}
      actions={<div className="fleet-actions"><Link className="button secondary" to={`/usage?team=${encodeURIComponent(team)}`}>Usage &amp; cost</Link>{membership && <button type="button" onClick={() => setCreating(true)}><Plus size={14} aria-hidden="true" />New machine</button>}</div>}>
          {list.length > 0 && (
            <p className="fleet-summary">
              {running} of {list.length} running, {working} of {allThreads.length} {allThreads.length === 1 ? "thread" : "threads"} working.
              {otherBuild > 0 && ` ${otherBuild} on a host running another Hearth build.`}
              <span className="dim">
                {usage.data ? " Usage measured on each host, every 15 seconds." : " Resources show configured capacity, not live usage."}
              </span>
            </p>
          )}

      {machines.error && <ErrorNote error={machines.error} what={`team ${team}`} />}
      {machines.isPending && <p role="status">Loading machines…</p>}
      {machines.data?.length === 0 && (
        <section className="console-panel console-empty">
          <span className="console-empty-symbol" aria-hidden="true"><Server size={26} strokeWidth={1.3} /></span>
          <h2>Your next project starts here</h2>
          <p>No machines you can see in this team yet.</p>
          {membership && (
            <p>
              Choose New machine to create a persistent environment. Your files stay with it between sessions.
            </p>
          )}
        </section>
      )}
      {list.length > 0 && (
        <>
          <MachineMap machines={list} usage={usage.data} threads={allThreads} onSelect={select} />
          <ul className="fleet-grid" aria-label="Machines">
            {list.map((m) => (
              <li key={m.id}>
                <MachineCard
                  team={team}
                  machine={m}
                  usage={usageOf.get(m.id)}
                  threads={allThreads.filter((t) => t.machine_id === m.id)}
                  trialOf={m.trial_of ? (list.find((x) => x.id === m.trial_of)?.name ?? "a machine you can't see") : undefined}
                />
              </li>
            ))}
          </ul>
        </>
      )}
      <CreateMachineDialog team={team} open={creating} onClose={() => setCreating(false)} />
    </ConsolePage>
  );
}
