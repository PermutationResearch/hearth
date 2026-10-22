import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { bytes, percent } from "../format";
import type { Machine, MachineUsage, Thread } from "../types";

/** Where one machine sits on the map, and the box its label takes. */
export interface MapNode {
  id: string;
  x: number;
  y: number;
  r: number;
  /** The wire to the hub: a quadratic curve from the node through `q`. */
  q: { x: number; y: number };
  label: { x: number; y: number; left: number; right: number };
}

export interface MapLayout {
  width: number;
  height: number;
  hub: { x: number; y: number };
  orbits: { rx: number; ry: number }[];
  nodes: MapNode[];
}

// Seats as Sidefleet places them: upper left on the inner orbit, upper right
// on the outer, then the sides and the top. The space under the hub stays
// clear for its own label. [degrees, orbit]
const SEATS: [number, number][] = [[-128, 0], [-24, 1], [182, 1], [-2, 0], [-90, 1], [154, 0], [26, 1], [-156, 1], [-52, 0]];
const NAME_CHAR = 7.3;
const META_CHAR = 6.1;
const LABEL_PAD = 6;
const EDGE = 8;

/** The label's width from its text, so layout needs no measuring. */
export function labelWidth(name: string, meta: string): number {
  return Math.max(name.length * NAME_CHAR, meta.length * META_CHAR) + 2 * LABEL_PAD;
}

/** Lays the map out for a panel of this size. Every label stays inside it. */
export function layoutMap(width: number, height: number, labels: { id: string; name: string; meta: string }[]): MapLayout {
  const narrow = width < 640;
  const hub = { x: width / 2, y: height / 2 + 2 };
  const orbits = [
    { rx: Math.min(190, width * (narrow ? 0.3 : 0.21)), ry: Math.min(82, height * 0.25) },
    { rx: Math.min(310, width * (narrow ? 0.4 : 0.33)), ry: Math.min(124, height * 0.37) },
  ];
  const r = narrow ? 17 : 20;
  const nodes = labels.map(({ id, name, meta }, i): MapNode => {
    const [deg, orbit] = SEATS[i % SEATS.length];
    const a = (deg * Math.PI) / 180;
    const x = hub.x + orbits[orbit].rx * Math.cos(a);
    const y = hub.y + orbits[orbit].ry * Math.sin(a);
    const dx = hub.x - x;
    const dy = hub.y - y;
    const q = { x: (x + hub.x) / 2 - dy * 0.16, y: (y + hub.y) / 2 + dx * 0.16 };
    const w = labelWidth(name, meta);
    let left = x - w / 2;
    left = Math.max(EDGE, Math.min(width - EDGE - w, left));
    const above = y > hub.y + 10;
    return { id, x, y, r, q, label: { x: left + w / 2, y: above ? y - r - 26 : y + r + 18, left, right: left + w } };
  });
  return { width, height, hub, orbits, nodes };
}

/** A point on a node's wire: t = 0 at the machine, 1 at the hub. */
export function wireAt(node: MapNode, hub: { x: number; y: number }, t: number): { x: number; y: number } {
  const u = 1 - t;
  return {
    x: u * u * node.x + 2 * u * t * node.q.x + t * t * hub.x,
    y: u * u * node.y + 2 * u * t * node.q.y + t * t * hub.y,
  };
}

function reducedMotion(): boolean {
  return typeof window.matchMedia !== "function" || window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

const SVG = "http://www.w3.org/2000/svg";

/** The live map: the control plane in the middle and the team's machines on
 * two orbits around it. Each machine is a ring showing the share of its vCPUs
 * in use. A green pulse runs to the hub when a machine's usage sample is new (a
 * heartbeat); a violet one runs out to a machine while a thread works there (a
 * task). With reduced motion nothing moves; heartbeats are still counted. */
export function MachineMap({
  machines,
  usage,
  threads,
  onSelect,
}: {
  machines: Machine[];
  usage?: MachineUsage[];
  threads: Thread[];
  onSelect: (machine: Machine) => void;
}) {
  const panel = useRef<HTMLElement>(null);
  const fx = useRef<SVGGElement>(null);
  const [size, setSize] = useState({ width: 960, height: 340 });
  const [beats, setBeats] = useState(0);
  const [hovered, setHovered] = useState<string | null>(null);
  const usageOf = new Map(usage?.map((u) => [u.machine, u]));
  const working = (m: Machine) => threads.some((t) => t.machine_id === m.id && t.state === "running");
  const cpuOf = (m: Machine) => {
    const u = usageOf.get(m.id);
    return m.state === "running" && u && !u.stale && u.cpu_percent != null ? u.cpu_percent : null;
  };
  const metaOf = (m: Machine) => {
    if (m.state !== "running") return m.state;
    const cpu = cpuOf(m);
    return `${working(m) ? "working" : "idle"}${cpu != null ? ` · CPU ${percent(cpu)}` : ""}`;
  };
  const layout = layoutMap(size.width, size.height, machines.map((m) => ({ id: m.id, name: m.name, meta: metaOf(m) })));
  const layoutRef = useRef(layout);
  layoutRef.current = layout;

  useEffect(() => {
    const el = panel.current;
    if (!el || typeof ResizeObserver !== "function") return;
    const watch = new ResizeObserver(([entry]) => {
      const { width, height } = entry.contentRect;
      if (width > 0 && height > 0) setSize({ width, height });
    });
    watch.observe(el);
    return () => watch.disconnect();
  }, []);

  // A pulse along a machine's wire: a glowing dot with a short tail, and a
  // ripple where it lands.
  const fire = (id: string, kind: "heartbeat" | "task") => {
    const node = layoutRef.current.nodes.find((n) => n.id === id);
    const layer = fx.current;
    if (!node || !layer || reducedMotion() || typeof requestAnimationFrame !== "function") {
      if (kind === "heartbeat") setBeats((b) => b + 1);
      return;
    }
    const hub = layoutRef.current.hub;
    const tone = kind === "task" ? "task" : "heartbeat";
    const dots = [3.8, 2.8, 2, 1.4].map((r, i) => {
      const dot = document.createElementNS(SVG, "circle");
      dot.setAttribute("r", String(r));
      dot.setAttribute("class", `fleet-pulse fleet-pulse-${tone}${i === 0 ? " head" : ""}`);
      dot.setAttribute("opacity", String(1 - i * 0.22));
      layer.appendChild(dot);
      return dot;
    });
    const start = performance.now();
    const step = (now: number) => {
      const k = Math.min(1, (now - start) / 1500);
      dots.forEach((dot, i) => {
        const kk = Math.max(0, k - i * 0.035);
        const eased = kk < 0.5 ? 2 * kk * kk : 1 - (-2 * kk + 2) ** 2 / 2;
        const p = wireAt(node, hub, kind === "task" ? 1 - eased : eased);
        dot.setAttribute("cx", String(p.x));
        dot.setAttribute("cy", String(p.y));
      });
      if (k < 1) {
        requestAnimationFrame(step);
        return;
      }
      dots.forEach((dot) => dot.remove());
      const end = kind === "task" ? { x: node.x, y: node.y, r: node.r } : { x: hub.x, y: hub.y, r: 24 };
      const ring = document.createElementNS(SVG, "circle");
      ring.setAttribute("class", `fleet-ripple fleet-pulse-${tone}`);
      ring.setAttribute("cx", String(end.x));
      ring.setAttribute("cy", String(end.y));
      ring.setAttribute("r", String(end.r));
      layer.appendChild(ring);
      setTimeout(() => ring.remove(), 950);
      if (kind === "heartbeat") setBeats((b) => b + 1);
    };
    requestAnimationFrame(step);
  };
  const fireRef = useRef(fire);
  fireRef.current = fire;

  // A heartbeat for every machine whose sample is newer than the last one seen.
  const seen = useRef(new Map<string, number>());
  useEffect(() => {
    for (const u of usage ?? []) {
      if (u.sampled_at_unix == null || u.stale || !u.running) continue;
      const before = seen.current.get(u.machine);
      seen.current.set(u.machine, u.sampled_at_unix);
      if (before !== undefined && u.sampled_at_unix > before) fireRef.current(u.machine, "heartbeat");
    }
  }, [usage]);

  // A task pulse every few seconds while a thread works on a machine.
  const busy = machines.filter(working).map((m) => m.id).join(",");
  useEffect(() => {
    if (!busy) return;
    const ids = busy.split(",");
    const timer = setInterval(() => ids.forEach((id) => fireRef.current(id, "task")), 2900);
    return () => clearInterval(timer);
  }, [busy]);

  const running = machines.filter((m) => m.state === "running").length;
  const hub = layout.hub;
  const hubLabel = `control plane · ${running} of ${machines.length} running`;
  const hubWidth = labelWidth("Hearth", hubLabel);
  const tip = hovered ? machines.find((m) => m.id === hovered) : undefined;
  const tipNode = tip && layout.nodes.find((n) => n.id === tip.id);
  const tipUsage = tip && usageOf.get(tip.id);
  const tipCpu = tip ? cpuOf(tip) : null;
  const tipThreads = tip ? threads.filter((t) => t.machine_id === tip.id) : [];

  return (
    <section className="panel fleet-map" ref={panel} aria-label="Live map of the control plane and its machines">
      <svg viewBox={`0 0 ${layout.width} ${layout.height}`} role="group" aria-label="Machines around the control plane">
        <g aria-hidden="true">
          {layout.orbits.map((o, i) => (
            <ellipse key={i} className="fleet-orbit" cx={hub.x} cy={hub.y} rx={o.rx} ry={o.ry} />
          ))}
          {layout.nodes.map((n) => (
            <path
              key={n.id}
              className={`fleet-wire${hovered === n.id ? " lit" : ""}`}
              d={`M ${n.x} ${n.y} Q ${n.q.x} ${n.q.y} ${hub.x} ${hub.y}`}
            />
          ))}
          <circle className="fleet-hub-ring" cx={hub.x} cy={hub.y} r={42} />
          <circle className="fleet-hub-ring" cx={hub.x} cy={hub.y} r={33} />
          <circle className="fleet-hub-core" cx={hub.x} cy={hub.y} r={24} />
          <g transform={`translate(${hub.x - 11} ${hub.y - 11}) scale(0.6875)`}>
            <rect width={32} height={32} rx={8} className="fleet-mark" />
            <path className="fleet-flame" d="M16 5c1 5 7 8 7 14a7 7 0 0 1-14 0c0-3 1.5-5 3.5-6.5C12.5 15 14 16 15 16c0-4-1-7 1-11z" />
          </g>
          <Label x={hub.x} y={hub.y + 58} width={hubWidth} name="Hearth" meta={hubLabel} />
        </g>
        {machines.map((m) => {
          const n = layout.nodes.find((node) => node.id === m.id);
          if (!n) return null;
          const run = m.state === "running";
          const busyHere = working(m);
          const cpu = cpuOf(m) ?? 0;
          const c = 2 * Math.PI * n.r;
          const choose = () => onSelect(m);
          const key = (event: KeyboardEvent) => {
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault();
              choose();
            }
          };
          return (
            <g
              key={m.id}
              className={`fleet-node${run ? "" : " stopped"}${busyHere ? " working" : ""}`}
              role="button"
              tabIndex={0}
              aria-label={`${m.name}, ${metaOf(m)}. Show its card`}
              onClick={choose}
              onKeyDown={key}
              onMouseEnter={() => setHovered(m.id)}
              onMouseLeave={() => setHovered(null)}
              onFocus={() => setHovered(m.id)}
              onBlur={() => setHovered(null)}
            >
              <circle className="fleet-halo" cx={n.x} cy={n.y} r={n.r} />
              <circle className="fleet-node-base" cx={n.x} cy={n.y} r={n.r} />
              {run && (
                <>
                  <circle className="fleet-node-track" cx={n.x} cy={n.y} r={n.r} />
                  <circle
                    className="fleet-node-cpu"
                    cx={n.x}
                    cy={n.y}
                    r={n.r}
                    transform={`rotate(-90 ${n.x} ${n.y})`}
                    strokeDasharray={`${Math.max(cpu > 0 ? 3 : 0, (cpu / 100) * c)} ${c}`}
                  />
                </>
              )}
              <g className="fleet-glyph" transform={`translate(${n.x - 7.2} ${n.y - 7.2}) scale(0.6)`} aria-hidden="true">
                <rect x={2} y={2} width={20} height={8} rx={2} />
                <rect x={2} y={14} width={20} height={8} rx={2} />
                <line x1={6} y1={6} x2={6.01} y2={6} />
                <line x1={6} y1={18} x2={6.01} y2={18} />
              </g>
              {run && (
                <circle
                  className={`fleet-node-dot ${busyHere ? "task" : "heartbeat"}`}
                  cx={n.x + n.r * 0.72}
                  cy={n.y - n.r * 0.72}
                  r={4.2}
                />
              )}
              <Label x={n.label.x} y={n.label.y} width={n.label.right - n.label.left} name={m.name} meta={metaOf(m)} />
            </g>
          );
        })}
        <g ref={fx} aria-hidden="true" />
      </svg>
      <div className="fleet-map-bar">
        {usage ? (
          <span className="fleet-live">
            <i aria-hidden="true" />
            Live <small className="fleet-long">· usage every 15 s</small>
          </span>
        ) : (
          <span className="fleet-live off">Configured capacity only</span>
        )}
        <span role="status">
          <b>{beats}</b> {beats === 1 ? "heartbeat" : "heartbeats"}
          <span className="fleet-long"> while you watched</span>
        </span>
      </div>
      <div className="fleet-map-foot" aria-hidden="true">
        <div>
          <span><i className="heartbeat" />Heartbeat, machine to control plane</span>
          <span><i className="task" />Task, work sent to a machine</span>
        </div>
        <span className="fleet-ring-key">
          <svg viewBox="0 0 16 16">
            <circle cx={8} cy={8} r={6} className="fleet-node-track" />
            <circle cx={8} cy={8} r={6} className="fleet-node-cpu" strokeDasharray="13 38" transform="rotate(-90 8 8)" />
          </svg>
          Ring: share of the machine's vCPUs in use
        </span>
      </div>
      {tip && tipNode && (
        <div
          className="fleet-tip"
          style={{
            left: Math.min(layout.width - 196, Math.max(12, tipNode.x + tipNode.r + 16)),
            top: Math.max(40, tipNode.y - 46),
          }}
        >
          <strong>{tip.name}</strong>
          <dl>
            <dt>State</dt>
            <dd>{tip.state}</dd>
            <dt>CPU</dt>
            <dd>{tipCpu != null ? `${percent(tipCpu)} of ${tip.vcpus} vCPU` : "—"}</dd>
            <dt>Memory</dt>
            <dd>
              {tip.state === "running" && tipUsage && !tipUsage.stale && tipUsage.memory_bytes != null
                ? `${bytes(tipUsage.memory_bytes)} of ${bytes(tipUsage.memory_allocated_bytes)}`
                : `${bytes(tip.mem_mib * 2 ** 20)} set`}
            </dd>
            <dt>Threads</dt>
            <dd>
              {tipThreads.filter((t) => t.state === "running").length} of {tipThreads.length} working
            </dd>
          </dl>
        </div>
      )}
    </section>
  );
}

/** A label on a card-coloured chip, so orbits and wires never cross the text. */
function Label({ x, y, width, name, meta }: { x: number; y: number; width: number; name: string; meta: string }) {
  return (
    <g className="fleet-label">
      <rect x={x - width / 2} y={y - 14} width={width} height={34} rx={7} />
      <text className="fleet-label-name" x={x} y={y} textAnchor="middle">
        {name}
      </text>
      <text className="fleet-label-meta" x={x} y={y + 15} textAnchor="middle">
        {meta}
      </text>
    </g>
  );
}
