import { Link } from "react-router";
import { bytes, minutes, percent } from "../format";
import { PowerButton } from "../pages/PowerButton";
import type { Machine, MachineUsage, Thread } from "../types";
import { StateBadge } from "./StateBadge";

const GIB = 2 ** 30;

/** "0.2 / 1 GiB": both figures in the total's unit. */
export function usedOf(used: number, total: number): string {
  const unit = total >= GIB ? GIB : 2 ** 20;
  const figure = (n: number) => {
    const v = n / unit;
    return v >= 10 || Number.isInteger(v) ? String(Math.round(v)) : v.toFixed(1);
  };
  return `${figure(used)} / ${figure(total)} ${unit === GIB ? "GiB" : "MiB"}`;
}

export const BUILD: Record<MachineUsage["host_build"], string> = {
  same: "Same as the control plane",
  different: "Differs from the control plane",
  // Not reported, or a `-dirty` build label, which cannot prove equality.
  unknown: "Not confirmed",
};

/** One machine at a glance: CPU now and lately, memory and disk against what
 * it was given, its threads, and its host's build. A stale sample shows
 * nothing live. A trial copy says whose copy it is (`trialOf`, its source's
 * name), since it costs machine minutes while it exists. */
export function MachineCard({ team, machine, usage, threads, trialOf }: { team: string; machine: Machine; usage?: MachineUsage; threads: Thread[]; trialOf?: string }) {
  const live = usage && !usage.stale ? usage : undefined;
  const run = machine.state === "running";
  const cpu = run && live ? live.cpu_percent : null;
  const held = run && live ? live.memory_bytes : null;
  const working = threads.filter((t) => t.state === "running").length;
  const slots = Math.min(8, Math.max(3, threads.length));
  const models = [...new Set(threads.map((t) => t.model))].slice(0, 3);
  const latest = [...threads].sort((a, b) => b.created_at_unix - a.created_at_unix).find((t) => t.title);
  const href = `/machines/${encodeURIComponent(team)}/${encodeURIComponent(machine.name)}`;
  return (
    <article className="panel fleet-card" id={`machine-card-${machine.id}`} aria-labelledby={`machine-${machine.id}`}>
      <header className="fleet-card-head">
        <h2 id={`machine-${machine.id}`}>
          <Link to={href}>{machine.name}</Link>
        </h2>
        <StateBadge machine={machine} />
      </header>
      <p className="fleet-sub">
        {trialOf !== undefined ? <>trial copy of {trialOf} · </> : null}
        {machine.image} · stops after {minutes(machine.idle_stop_minutes)} idle
      </p>

      <div className="fleet-cpu">
        <div>
          <div className="fleet-cpu-figure">{cpu != null ? percent(cpu) : "—"}</div>
          <div className="fleet-caption">CPU, {machine.vcpus} vCPU</div>
        </div>
        {cpu != null && live && live.cpu_recent.length >= 2 ? (
          <Spark values={live.cpu_recent} />
        ) : (
          <div className="fleet-caption fleet-cpu-note">
            {!run ? "Stopped: no CPU in use" : live ? "A rate needs two samples" : "No recent sample"}
          </div>
        )}
      </div>

      <div className="fleet-meters">
        <div>
          <div className="fleet-meter-row">
            <span>Memory</span>
            <span>{held != null && live ? usedOf(held, live.memory_allocated_bytes) : `${bytes(machine.mem_mib * 2 ** 20)} set`}</span>
          </div>
          <Meter used={held ?? 0} total={live?.memory_allocated_bytes ?? machine.mem_mib * 2 ** 20} label="Memory held of allocated" live={held != null} />
        </div>
        <div>
          <div className="fleet-meter-row">
            <span>Disk</span>
            <span>
              {live?.disk_bytes != null && live.disk_provisioned_bytes != null
                ? `${bytes(Math.max(0, live.disk_provisioned_bytes - live.disk_bytes))} free`
                : machine.disk_gib == null ? "Disk size pending" : `${machine.disk_gib} GiB set`}
            </span>
          </div>
          {(live?.disk_provisioned_bytes != null || machine.disk_gib != null) && <Meter
            used={live?.disk_bytes ?? 0}
            total={live?.disk_provisioned_bytes ?? (machine.disk_gib ?? 0) * GIB}
            label="Disk written of provisioned"
            live={live?.disk_bytes != null && live.disk_provisioned_bytes != null}
          />}
        </div>
      </div>

      <div className="fleet-meter-row">
        <span>Threads</span>
        <span>
          {working} of {threads.length} working
        </span>
      </div>
      <div className="fleet-slots" aria-hidden="true">
        {Array.from({ length: slots }, (_, i) => (
          <span key={i} className={i < working ? "on" : ""} />
        ))}
      </div>

      <div className="fleet-badges">
        <span className="fleet-badge">
          <span className="fleet-check" aria-hidden="true">✓</span>Hearth agent <small>built in</small>
        </span>
        {models.map((model) => (
          <span key={model} className="fleet-badge">
            {model}
          </span>
        ))}
      </div>
      <p className="fleet-note">
        {threads.length} {threads.length === 1 ? "thread" : "threads"}
        {latest && `, latest “${latest.title}”`}
      </p>

      <footer className="fleet-card-foot">
        <span>
          Host build <span className={live?.host_build === "different" ? "fleet-warn" : ""}>{live ? BUILD[live.host_build] : "—"}</span>
        </span>
        <PowerButton team={team} machine={machine} />
      </footer>
    </article>
  );
}

/** Used against total, as a bar; empty without a live figure. Amber past 75%. */
export function Meter({ used, total, label, live }: { used: number; total: number; label: string; live: boolean }) {
  const share = live && total > 0 ? Math.min(1, used / total) : 0;
  return (
    <div
      className="fleet-bar"
      role="meter"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={total}
      aria-valuenow={live ? Math.min(used, total) : 0}
      aria-valuetext={live ? `${bytes(used)} of ${bytes(total)}` : "no live figure"}
    >
      <span className={share > 0.75 ? "hot" : ""} style={{ width: `${share > 0 ? Math.max(2, share * 100) : 0}%` }} />
    </div>
  );
}

/** The last CPU readings, oldest first, on a fixed 0–100% scale so that a
 * quiet machine looks quiet. */
export function Spark({ values }: { values: number[] }) {
  const top = Math.max(100, ...values);
  const last = values.length - 1;
  const points = values.map((v, i) => `${(i / last) * 100},${100 - (v / top) * 100}`).join(" ");
  const summary = `CPU over the last ${values.length} samples: from ${percent(Math.min(...values))} to ${percent(Math.max(...values))}, now ${percent(values[last])}`;
  return (
    <svg className="fleet-spark" viewBox="0 0 100 100" preserveAspectRatio="none" role="img" aria-label={summary}>
      <line className="base" x1={0} y1={35} x2={100} y2={35} />
      <polygon points={`0,100 ${points} 100,100`} />
      <polyline points={points} />
    </svg>
  );
}
