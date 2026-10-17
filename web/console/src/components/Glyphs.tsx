import {
  AppWindow,
  Bot,
  FilePen,
  FilePlus,
  FileText,
  ListChecks,
  type LucideIcon,
  Terminal,
  Users,
  Wrench,
} from "lucide-react";
import type { CallKind } from "../threads";
import type { ThreadState } from "../types";

/** Icons at Zeron's weight: thin strokes, the colour of the text around them. */
export const STROKE = 1.75;

/** Zeron's working glyph: a 3×2 grid of cells lit in turn. Drawn with CSS
 * only; it carries no text, so its fading never touches contrast. */
export function PixelSpinner() {
  return (
    <span className="pixel-spinner" aria-hidden="true">
      <i />
      <i />
      <i />
      <i />
      <i />
      <i />
    </span>
  );
}

/** A thread's state as a glyph: the spinner while it works, a dot when it
 * needs a person or failed, nothing at rest. */
export function StatusGlyph({ state }: { state: ThreadState }) {
  if (state === "running") return <PixelSpinner />;
  if (state === "waiting_approval" || state === "waiting_budget" || state === "paused_access") {
    return <span className="status-dot attention" aria-hidden="true" />;
  }
  if (state === "failed") return <span className="status-dot failed" aria-hidden="true" />;
  return <span className="status-dot rest" aria-hidden="true" />;
}

const TOOL_ICON: Record<CallKind, LucideIcon> = {
  command: Terminal,
  read: FileText,
  write: FilePlus,
  edit: FilePen,
  agent: Bot,
  teammate: Users,
  page: AppWindow,
  tasks: ListChecks,
  other: Wrench,
};

export function ToolIcon({ kind }: { kind: CallKind }) {
  const Icon = TOOL_ICON[kind];
  return <Icon size={15} strokeWidth={STROKE} aria-hidden="true" />;
}
