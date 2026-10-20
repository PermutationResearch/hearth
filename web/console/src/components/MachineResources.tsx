import { Cpu, HardDrive, MemoryStick } from "lucide-react";
import { memory } from "../format";
import type { Machine } from "../types";
import { STROKE } from "./Glyphs";

/** Configured capacity, never an estimate of live guest utilization. */
export function MachineResources({ machine, compact = false }: { machine: Machine; compact?: boolean }) {
  return (
    <dl className={`machine-resources${compact ? " machine-resources-compact" : ""}`} aria-label="Configured resources">
      <div className="machine-resource resource-cpu">
        <dt><Cpu size={18} strokeWidth={STROKE} aria-hidden="true" /> CPU</dt>
        <dd><span className="resource-value">{machine.vcpus} <small>vCPU</small></span><span className="resource-caption">Allocated virtual CPUs</span></dd>
      </div>
      <div className="machine-resource resource-memory">
        <dt><MemoryStick size={18} strokeWidth={STROKE} aria-hidden="true" /> Memory</dt>
        <dd><span className="resource-value">{memory(machine.mem_mib)}</span><span className="resource-caption">Allocated memory</span></dd>
      </div>
      <div className="machine-resource resource-disk">
        <dt><HardDrive size={18} strokeWidth={STROKE} aria-hidden="true" /> Disk</dt>
        <dd><span className="resource-value">{machine.disk_gib} <small>GiB</small></span><span className="resource-caption">Provisioned storage</span></dd>
      </div>
    </dl>
  );
}
