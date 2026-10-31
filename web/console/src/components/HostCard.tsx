import { ago, bytes, percent, shortAgo } from "../format";
import type { HostOverview } from "../types";
import { BUILD, Meter, Spark, usedOf } from "./MachineCard";

const GIB = 2 ** 30;
const MIB = 2 ** 20;

/** One host at a glance, for instance admins: its machines' CPU now and at
 * its last reports, the memory they hold and the pool's free space against
 * what the host has, what it has given out, and its build. A pool figure too
 * old to trust says how old it is instead of drawing a bar. */
export function HostCard({ host }: { host: HostOverview }) {
  const id = `host-${host.name}`;
  const memoryTotal = host.mem_mib != null ? host.mem_mib * MIB : null;
  const poolTotal = host.disk_gib != null ? host.disk_gib * GIB : null;
  const poolFree = host.pool_available_bytes;
  const poolUsed = poolFree != null && poolTotal != null ? Math.max(0, poolTotal - poolFree) : null;
  const poolLive = !host.pool_stale && poolUsed != null;
  const slots = Math.min(8, Math.max(3, host.machines));
  return (
    <article className="panel fleet-card" aria-labelledby={id}>
      <header className="fleet-card-head">
        <h2 id={id}>{host.name}</h2>
        <span className={`badge badge-${host.schedulable ? "ok" : "busy"}`} title={host.schedulable ? "New machines may be placed here" : "Cordoned: no new machines are placed here"}>
          <span className="dot" aria-hidden="true" />
          {host.schedulable ? "Accepting machines" : "Cordoned"}
        </span>
      </header>
      <p className="fleet-sub">
        {capacity(host)}
        {host.sampled_at_unix != null && <> · reported {ago(host.sampled_at_unix)}</>}
      </p>

      <div className="fleet-cpu">
        <div>
          <div className="fleet-cpu-figure">{host.cpu_percent != null ? percent(host.cpu_percent) : "—"}</div>
          <div className="fleet-caption">CPU used by machines{host.vcpus != null && `, ${host.vcpus} vCPU`}</div>
        </div>
        {host.cpu_percent != null && host.cpu_recent.length >= 2 ? (
          <Spark values={host.cpu_recent} />
        ) : (
          <div className="fleet-caption fleet-cpu-note">
            {host.vcpus == null ? "Its vCPUs are not known" : host.running === 0 ? "No machine running" : host.cpu_percent == null ? "A rate needs two samples" : "A line needs two reports"}
          </div>
        )}
      </div>

      <div className="fleet-meters">
        <div>
          <div className="fleet-meter-row">
            <span>Memory</span>
            <span>{host.memory_bytes != null && memoryTotal != null ? usedOf(host.memory_bytes, memoryTotal) : memoryTotal != null ? `${bytes(memoryTotal)} total` : "Not known"}</span>
          </div>
          <Meter used={host.memory_bytes ?? 0} total={memoryTotal ?? 0} label="Memory held by machines of the host's" live={host.memory_bytes != null && memoryTotal != null} />
        </div>
        <div>
          <div className="fleet-meter-row">
            <span>Pool</span>
            <span>
              {poolFree == null ? "Not reported" : host.pool_stale && host.pool_sampled_at_unix != null ? `${bytes(poolFree)} free, ${shortAgo(host.pool_sampled_at_unix)} old` : `${bytes(poolFree)} free`}
            </span>
          </div>
          <Meter used={poolLive ? (poolUsed ?? 0) : 0} total={poolTotal ?? 0} label="Pool used of the host's disk" live={poolLive} />
        </div>
      </div>

      <div className="fleet-meter-row">
        <span>Machines</span>
        <span>{host.running} of {host.machines} running</span>
      </div>
      <div className="fleet-slots" aria-hidden="true">
        {Array.from({ length: slots }, (_, i) => (
          <span key={i} className={i < host.running ? "on" : ""} />
        ))}
      </div>
      <p className="fleet-note">
        Given out: {given(host.vcpus_allocated, host.vcpus, "vCPU")} · {given(host.mem_mib_allocated * MIB, memoryTotal, "memory")} · {given(host.disk_gib_allocated * GIB, poolTotal, "disk")}
      </p>

      <footer className="fleet-card-foot">
        <span>
          Host build <span className={host.host_build === "different" ? "fleet-warn" : ""}>{BUILD[host.host_build]}</span>
          {host.build && host.build !== "unknown" && <code className="host-build-label"> {host.build}</code>}
        </span>
      </footer>
    </article>
  );
}

/** "4 vCPU · 2 GiB · 20 GiB disk, reported": the capacity placement uses. */
function capacity(host: HostOverview): string {
  if (host.vcpus == null && host.mem_mib == null && host.disk_gib == null) return "Capacity not reported yet";
  const parts = [
    host.vcpus != null ? `${host.vcpus} vCPU` : null,
    host.mem_mib != null ? bytes(host.mem_mib * MIB) : null,
    host.disk_gib != null ? `${host.disk_gib} GiB disk` : null,
  ].filter(Boolean);
  return `${parts.join(" · ")}${host.capacity_source === "set" ? ", set by hand" : ""}`;
}

/** "3 of 4 vCPU", or the allocation alone when the capacity is unknown. */
function given(allocated: number, total: number | null, what: "vCPU" | "memory" | "disk"): string {
  if (what === "vCPU") return total != null ? `${allocated} of ${total} vCPU` : `${allocated} vCPU`;
  return total != null ? `${usedOf(allocated, total)} ${what}` : `${bytes(allocated)} ${what}`;
}
