import { Cpu, HardDrive, MemoryStick } from "lucide-react";
import { useState, type PointerEvent } from "react";
import { bytes, memory, percent } from "../format";
import type { Machine, MachineUsage } from "../types";
import { STROKE } from "./Glyphs";

/** A machine's resources: what it uses now, when its host reported lately, and
 * otherwise what it is configured with. A stale figure is never shown. */
export function MachineResources({ machine, usage, compact = false }: { machine: Machine; usage?: MachineUsage; compact?: boolean }) {
  const live = usage && !usage.stale ? usage : undefined;
  const cpu = live?.running ? live.cpu_percent : null;
  const held = live?.running ? live.memory_bytes : null;
  const written = live ? live.disk_bytes : null;
  return (
    <dl className={`machine-resources${compact ? " machine-resources-compact" : ""}`} aria-label={live ? "Resources in use" : "Configured resources"}>
      <div className="machine-resource resource-cpu">
        <dt><Cpu size={18} strokeWidth={STROKE} aria-hidden="true" /> CPU</dt>
        {cpu != null ? (
          <dd>
            <span className="resource-value">{percent(cpu)}</span>
            <span className="resource-caption">Of {machine.vcpus} vCPU, Firecracker's own work included</span>
            {live && live.cpu_recent.length >= 2 && <Sparkline values={live.cpu_recent} />}
          </dd>
        ) : (
          <dd>
            <span className="resource-value">{machine.vcpus} <small>vCPU</small></span>
            <span className="resource-caption">{live?.running ? "Allocated; a rate needs two samples" : "Allocated virtual CPUs"}</span>
          </dd>
        )}
      </div>
      <div className="machine-resource resource-memory">
        <dt><MemoryStick size={18} strokeWidth={STROKE} aria-hidden="true" /> Memory</dt>
        {live && held != null ? (
          <dd>
            <span className="resource-value">{bytes(held)}</span>
            <span className="resource-caption">Held on its host, of {memory(machine.mem_mib)}</span>
            <Meter used={held} total={live.memory_allocated_bytes} label="Memory held of allocated" />
          </dd>
        ) : (
          <dd><span className="resource-value">{memory(machine.mem_mib)}</span><span className="resource-caption">Allocated memory</span></dd>
        )}
      </div>
      <div className="machine-resource resource-disk">
        <dt><HardDrive size={18} strokeWidth={STROKE} aria-hidden="true" /> Disk</dt>
        {live && written != null ? (
          <dd>
            <span className="resource-value">{bytes(written)}</span>
            <span className="resource-caption">Written to its volume{machine.disk_gib == null ? "" : `, of ${machine.disk_gib} GiB`}</span>
            {live.disk_provisioned_bytes != null && (
              <Meter used={written} total={live.disk_provisioned_bytes} label="Disk written of provisioned" />
            )}
          </dd>
        ) : (
          <dd><span className="resource-value">{machine.disk_gib == null ? "Pending" : <>{machine.disk_gib} <small>GiB</small></>}</span><span className="resource-caption">Provisioned storage</span></dd>
        )}
      </div>
    </dl>
  );
}

/** Used against total, as a bar: the figure beside it says the amount, the
 * bar the share. */
function Meter({ used, total, label }: { used: number; total: number; label: string }) {
  const share = total > 0 ? Math.min(1, used / total) : 0;
  return (
    <div
      className="usage-meter"
      role="meter"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={total}
      aria-valuenow={Math.min(used, total)}
      aria-valuetext={`${bytes(used)} of ${bytes(total)}`}
    >
      <span style={{ width: `${share * 100}%` }} />
    </div>
  );
}

/** The last CPU readings, oldest first, on a fixed 0–100% scale so that a
 * quiet machine looks quiet. Hovering shows the nearest reading. */
function Sparkline({ values }: { values: number[] }) {
  const [at, setAt] = useState<number | null>(null);
  const top = Math.max(100, ...values);
  const last = values.length - 1;
  const x = (i: number) => (i / last) * 100;
  const y = (v: number) => 100 - (v / top) * 100;
  const points = values.map((v, i) => `${x(i)},${y(v)}`).join(" ");
  const summary = `CPU over the last ${values.length} samples: from ${percent(Math.min(...values))} to ${percent(Math.max(...values))}, now ${percent(values[last])}`;
  const nearest = (event: PointerEvent<HTMLDivElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    if (box.width <= 0) return;
    const share = (event.clientX - box.left) / box.width;
    setAt(Math.max(0, Math.min(last, Math.round(share * last))));
  };
  const earlier = at === null ? 0 : last - at;
  return (
    <div className="usage-spark" role="img" aria-label={summary} onPointerMove={nearest} onPointerLeave={() => setAt(null)}>
      <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
        <polyline points={points} />
      </svg>
      {at !== null && (
        <>
          <span className="usage-spark-dot" style={{ left: `${x(at)}%`, top: `${y(values[at])}%` }} aria-hidden="true" />
          <span className={`usage-spark-tip${x(at) > 60 ? " usage-spark-tip-left" : ""}`} style={{ left: `${x(at)}%` }} aria-hidden="true">
            {percent(values[at])} <small>{earlier === 0 ? "latest" : `${earlier} ${earlier === 1 ? "sample" : "samples"} earlier`}</small>
          </span>
        </>
      )}
    </div>
  );
}
