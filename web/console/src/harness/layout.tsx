import { type CSSProperties, type ReactNode, useId, useMemo, useState } from "react";
import { SLOTS, type HarnessSlot, type LayoutNode, type UiProfile } from "./profile";

interface Rect { x: number; y: number; w: number; h: number }
interface Group { id: string; kind: "tabs" | "drawer"; slots: HarnessSlot[] }
function regions(root: LayoutNode) {
  const slots = new Map<HarnessSlot, Rect>();
  const groups: Group[] = [];
  function visit(node: LayoutNode, rect: Rect) {
    if (node.kind === "slot") { slots.set(node.slot, rect); return; }
    if (node.kind === "tabs" || node.kind === "drawer") {
      const names = node.children.flatMap(child => child.kind === "slot" ? [child.slot] : []);
      groups.push({ id: names.join("/"), kind: node.kind, slots: names });
      node.children.forEach(child => visit(child, rect));
      return;
    }
    const total = node.children.reduce((sum, child) => sum + (child.weight ?? 1), 0);
    let offset = 0;
    node.children.forEach(child => {
      const share = (child.weight ?? 1) / total;
      visit(child, node.kind === "row"
        ? { ...rect, x: rect.x + rect.w * offset, w: rect.w * share }
        : { ...rect, y: rect.y + rect.h * offset, h: rect.h * share });
      offset += share;
    });
  }
  visit(root, { x: 0, y: 0, w: 1, h: 1 });
  const boundaries = (axis: "x" | "y", size: "w" | "h") => [...new Set([...slots.values()].flatMap(r => [r[axis], r[axis] + r[size]]).map(n => Number(n.toFixed(8))))].sort((a, b) => a - b);
  return { slots, groups, columns: boundaries("x", "w"), rows: boundaries("y", "h") };
}
const labels: Record<HarnessSlot, string> = { conversation: "Conversation", composer: "Message", artifacts: "Artifacts", changes: "Changes", usage: "Usage", "tool-details": "Tool details" };
function tracks(lines: number[], contentTrack = -1) {
  const sizes = lines.slice(1).map((n, i) => n - lines[i]);
  // Fractions below 1fr leave unused space when another track takes its intrinsic minimum.
  const unit = Math.min(...sizes);
  return sizes.map((size, i) => `minmax(${i === contentTrack ? "min-content" : "0"}, ${size / unit}fr)`).join(" ");
}
const line = (lines: number[], value: number) => lines.indexOf(Number(value.toFixed(8))) + 1;

/** Stable sibling slots change CSS placement, never the mounted conversation controller. */
export function HarnessLayout({ profile, slots }: { profile: UiProfile; slots: Partial<Record<HarnessSlot, ReactNode>> }) {
  const layout = useMemo(() => regions(profile.layout), [profile.layout]);
  const composer = layout.slots.get("composer");
  const composerTrack = composer ? line(layout.rows, composer.y + composer.h) - 2 : -1;
  const [selected, setSelected] = useState<Record<string, HarnessSlot | undefined>>({});
  const [closed, setClosed] = useState<Record<string, boolean>>({});
  const prefix = useId();
  return <div className="harness-layout" style={{ gridTemplateColumns: tracks(layout.columns), gridTemplateRows: tracks(layout.rows, composerTrack) }}>
    {SLOTS.map(name => {
      const rect = layout.slots.get(name);
      const group = layout.groups.find(group => group.slots.includes(name));
      const choice = group ? selected[group.id] : undefined;
      const chosen = choice && group?.slots.includes(choice) ? choice : group?.slots[0];
      const drawer = group?.kind === "drawer";
      const drawerOpen = drawer && !!selected[group.id];
      const visible = !!rect && (!group || (drawer ? drawerOpen ? chosen === name : group.slots[0] === name : chosen === name));
      const style: CSSProperties = rect ? {
        gridColumn: `${line(layout.columns, rect.x)} / ${line(layout.columns, rect.x + rect.w)}`,
        gridRow: `${line(layout.rows, rect.y)} / ${line(layout.rows, rect.y + rect.h)}`,
      } : {};
      const optional = name !== "conversation" && name !== "composer";
      return <section key={name} className={`harness-slot harness-${name}${optional ? " harness-optional" : ""}`}
        data-slot={name} hidden={!visible} style={style} aria-label={labels[name]}>
        {optional && <div className="harness-panel-head">
          {group ? drawer ? <div role="group" aria-label="Workspace drawers">{group.slots.map(slot => <button key={slot} type="button"
            aria-expanded={drawerOpen && chosen === slot} aria-controls={`${prefix}-${slot}`} onClick={() => setSelected(old => ({ ...old, [group.id]: drawerOpen && chosen === slot ? undefined : slot }))}>
            {drawerOpen && chosen === slot ? "Close" : "Open"} {labels[slot]}
          </button>)}</div> : <div role="tablist" aria-label="Workspace panels">{group.slots.map(tab => <button key={tab} type="button" role="tab" aria-selected={chosen === tab}
            onClick={() => setSelected(old => ({ ...old, [group.id]: tab }))}>{labels[tab]}</button>)}</div> : <h2>{labels[name]}</h2>}
          {!drawer && <button type="button" className="quiet small" aria-expanded={!closed[name]} aria-label={`Toggle ${labels[name]}`} onClick={() => setClosed(old => ({ ...old, [name]: !old[name] }))}>{closed[name] ? "Open" : "Fold"}</button>}
        </div>}
        <div id={`${prefix}-${name}`} className="harness-slot-content" hidden={optional && (drawer ? !drawerOpen : !!closed[name])}>{optional && !rect ? null : slots[name] ?? <p className="dim small">No {labels[name].toLowerCase()} recorded for this thread.</p>}</div>
      </section>;
    })}
  </div>;
}
