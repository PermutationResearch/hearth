import { bytes, memory, percent } from "../format";
import type { Machine, MachineUsage } from "../types";

/** A machine's resources, as one quiet row: what it uses now, when its host
 * reported lately, and otherwise what it is configured with. A stale figure
 * is never shown. */
export function MachineResources({ machine, usage, compact = false }: { machine: Machine; usage?: MachineUsage; compact?: boolean }) {
  const live = usage && !usage.stale ? usage : undefined;
  const cpu = live?.running ? live.cpu_percent : null;
  const held = live?.running ? live.memory_bytes : null;
  const written = live ? live.disk_bytes : null;
  const recent = live && live.cpu_recent.length >= 2 ? live.cpu_recent : null;
  return (
    <dl className={`machine-resources${compact ? " machine-resources-compact" : ""}`} aria-label={live ? "Resources in use" : "Configured resources"}>
      <div className="machine-resource resource-cpu">
        <dt>CPU</dt>
        {cpu != null ? (
          <dd>
            <span className="resource-value">{percent(cpu)}</span>
            <span className="resource-caption">
              of {machine.vcpus} vCPU
              {recent && ` · ${percent(Math.min(...recent))}–${percent(Math.max(...recent))} over the last ${recent.length} samples`}
            </span>
          </dd>
        ) : (
          <dd>
            <span className="resource-value">{machine.vcpus} <small>vCPU</small></span>
            <span className="resource-caption">{live?.running ? "Allocated; a rate needs two samples" : "Allocated virtual CPUs"}</span>
          </dd>
        )}
      </div>
      <div className="machine-resource resource-memory">
        <dt>Memory</dt>
        {live && held != null ? (
          <dd>
            <span className="resource-value">{bytes(held)}</span>
            <span className="resource-caption">held, of {memory(machine.mem_mib)}</span>
            <Meter used={held} total={live.memory_allocated_bytes} label="Memory held of allocated" />
          </dd>
        ) : (
          <dd><span className="resource-value">{memory(machine.mem_mib)}</span><span className="resource-caption">Allocated memory</span></dd>
        )}
      </div>
      <div className="machine-resource resource-disk">
        <dt>Disk</dt>
        {live && written != null ? (
          <dd>
            <span className="resource-value">{bytes(written)}</span>
            <span className="resource-caption">written{machine.disk_gib == null ? "" : `, of ${machine.disk_gib} GiB`}</span>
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
