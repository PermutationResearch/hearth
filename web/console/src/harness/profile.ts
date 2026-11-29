const PROFILE_ID = /^[a-z0-9][a-z0-9-]{0,63}$/;

/** Portable presentation configuration. Runtime selection and authority are separate. */
export const SLOTS = ["conversation", "composer", "artifacts", "changes", "usage", "tool-details"] as const;
export type HarnessSlot = (typeof SLOTS)[number];
export type LayoutNode =
  | { kind: "slot"; slot: HarnessSlot; weight?: number }
  | { kind: "row" | "column" | "tabs" | "drawer"; children: LayoutNode[]; weight?: number };
export interface UiProfile {
  schemaVersion: 1;
  id: string;
  name: string;
  layout: LayoutNode;
  appearance: { palette: "graphite" | "paper"; density: "comfortable" | "compact"; replyWidth: number };
  renderers: { tool: "expanded" | "compact"; messages: "plain" | "bubbles"; artifact: "inline" | "panel" };
}
const object = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const exact = (o: Record<string, unknown>, keys: string[]) => Object.keys(o).every(key => keys.includes(key));
const choice = (v: unknown, values: readonly string[]) => typeof v === "string" && values.includes(v);
/** Unknown fields cannot introduce runtime or payment policy into an imported profile. */
export function parseProfile(value: unknown): UiProfile {
  if (!object(value) || !exact(value, ["schemaVersion", "id", "name", "layout", "appearance", "renderers"]) || value.schemaVersion !== 1 ||
    typeof value.id !== "string" || !PROFILE_ID.test(value.id) || typeof value.name !== "string" || !value.name.trim() || value.name.length > 100) {
    throw new Error("Expected a version 1 UI profile with an ID, name and presentation configuration.");
  }
  const seen = new Set<string>();
  let count = 0;
  function node(v: unknown, depth: number, optional = false): boolean {
    if (!object(v) || depth > 8 || ++count > 40 || (v.weight !== undefined && (typeof v.weight !== "number" || !Number.isFinite(v.weight) || v.weight <= 0 || v.weight > 100))) return false;
    if (v.kind === "slot") {
      if (!exact(v, ["kind", "slot", "weight"]) || !choice(v.slot, SLOTS) || seen.has(v.slot as string)) return false;
      if (optional && (v.slot === "conversation" || v.slot === "composer")) return false;
      seen.add(v.slot as string);
      return true;
    }
    if (!exact(v, ["kind", "children", "weight"]) || !choice(v.kind, ["row", "column", "tabs", "drawer"]) || !Array.isArray(v.children) || !v.children.length) return false;
    const toggle = v.kind === "tabs" || v.kind === "drawer";
    return v.children.every(child => (!toggle || (object(child) && child.kind === "slot")) && node(child, depth + 1, optional || toggle));
  }
  const a = value.appearance, r = value.renderers;
  if (!node(value.layout, 0) || !seen.has("conversation") || !seen.has("composer")) throw new Error("Layout must contain conversation and composer once, outside tabs/drawers; slots must be known and unique.");
  if (!object(a) || !exact(a, ["palette", "density", "replyWidth"]) || !choice(a.palette, ["graphite", "paper"]) || !choice(a.density, ["comfortable", "compact"]) || typeof a.replyWidth !== "number" || !Number.isInteger(a.replyWidth) || a.replyWidth < 480 || a.replyWidth > 1600) throw new Error("Invalid profile appearance.");
  if (!object(r) || !exact(r, ["tool", "messages", "artifact"]) || !choice(r.tool, ["expanded", "compact"]) || !choice(r.messages, ["plain", "bubbles"]) || !choice(r.artifact, ["inline", "panel"])) throw new Error("Invalid renderer selection.");
  return value as unknown as UiProfile;
}
const slot = (name: HarnessSlot, weight?: number): LayoutNode => ({ kind: "slot", slot: name, ...(weight ? { weight } : {}) });
const column = (...children: LayoutNode[]): LayoutNode => ({ kind: "column", children });
const profile = (id: string, name: string, layout: LayoutNode, override: Partial<Pick<UiProfile, "appearance" | "renderers">> = {}): UiProfile => parseProfile({
  schemaVersion: 1, id, name, layout,
  appearance: { palette: "graphite", density: "comfortable", replyWidth: 880 },
  renderers: { tool: "compact", messages: "plain", artifact: "inline" }, ...override,
});
export const BUNDLED_PROFILES: readonly UiProfile[] = [
  profile("hearth", "Hearth", column(slot("conversation", 8), slot("composer", 2)), {
    appearance: { palette: "graphite", density: "comfortable", replyWidth: 720 },
  }),
  profile("chatgpt-style", "ChatGPT style", column(slot("conversation", 8), slot("composer", 2)), {
    appearance: { palette: "graphite", density: "comfortable", replyWidth: 768 },
    renderers: { tool: "compact", messages: "bubbles", artifact: "inline" },
  }),
  profile("claude-style", "Claude style", { kind: "row", children: [column(slot("conversation", 8), slot("composer", 2)), slot("artifacts", 0.7)] }, {
    appearance: { palette: "paper", density: "comfortable", replyWidth: 720 },
    renderers: { tool: "compact", messages: "plain", artifact: "panel" },
  }),
  profile("workbench", "Workbench", { kind: "row", children: [column(slot("conversation", 8), slot("composer", 2)), { kind: "tabs", children: [slot("changes"), slot("artifacts"), slot("usage"), slot("tool-details")] }] }, {
    appearance: { palette: "graphite", density: "compact", replyWidth: 1200 },
    renderers: { tool: "expanded", messages: "plain", artifact: "panel" },
  }),
];
export function resolveProfile(value: unknown): UiProfile {
  try { return parseProfile(value); } catch { return BUNDLED_PROFILES[0]; }
}
export function exportProfile(profile: UiProfile): string { return JSON.stringify(parseProfile(profile), null, 2); }

export function hasSlot(node: LayoutNode, slot: HarnessSlot): boolean {
  return node.kind === "slot" ? node.slot === slot : node.children.some(child => hasSlot(child, slot));
}
