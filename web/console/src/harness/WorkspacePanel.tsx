import type { LucideIcon } from "lucide-react";
import { X } from "lucide-react";
import { type KeyboardEvent, type PointerEvent, type ReactNode, type RefObject, useEffect, useId, useRef, useState } from "react";
import { STROKE } from "../components/Glyphs";

export type PanelTab = "desktop" | "files" | "agents" | "tasks" | "artifacts";

export type PanelTabSpec = {
  id: PanelTab;
  label: string;
  icon: LucideIcon;
  /** A small number on the tab and its rail button (changed files, running agents). */
  count?: number;
  content: ReactNode;
};

const WIDTH_KEY = "hearth.sidePanelWidth";
const MIN_WIDTH = 320;
const MAX_WIDTH = 960;

function savedWidth(): number | null {
  try {
    const n = Number(window.localStorage.getItem(WIDTH_KEY));
    return Number.isFinite(n) && n >= MIN_WIDTH ? Math.min(n, MAX_WIDTH) : null;
  } catch {
    return null;
  }
}

function saveWidth(width: number) {
  try {
    window.localStorage.setItem(WIDTH_KEY, String(Math.round(width)));
  } catch {
    // Storage is a convenience: the panel works without it.
  }
}

/** What belongs to a thread, beside it: one tab at a time, collapsed to a
 * rail of icons on wide screens and a sheet over the thread on narrow ones
 * (`covers`). Its width is the viewer's, remembered in this browser. */
export function WorkspacePanel({ id, tabs, open, onOpen, covers, sheet }: {
  id: string;
  tabs: PanelTabSpec[];
  open: PanelTab | null;
  onOpen: (tab: PanelTab | null) => void;
  covers: boolean;
  sheet: RefObject<HTMLElement | null>;
}) {
  const tabIds = useId();
  const [width, setWidth] = useState<number | null>(savedWidth);
  const drag = useRef<{ start: number; width: number } | null>(null);
  const current = tabs.find((t) => t.id === open) ?? null;
  useEffect(() => {
    if (open && !current && tabs[0]) onOpen(tabs[0].id);
  }, [open, current, tabs, onOpen]);

  if (!current) {
    if (covers) return null;
    return (
      <nav className="workspace-rail" aria-label="Side panel">
        {tabs.map((t) => (
          <button key={t.id} type="button" className="icon-button" aria-label={`Open ${t.label}`} title={t.label}
            aria-controls={id} aria-expanded={false} onClick={() => onOpen(t.id)}>
            <t.icon size={16} strokeWidth={STROKE} aria-hidden="true" />
            {!!t.count && <span className="count" aria-hidden="true">{t.count}</span>}
          </button>
        ))}
      </nav>
    );
  }

  const resizeTo = (next: number) => {
    const clamped = Math.max(MIN_WIDTH, Math.min(MAX_WIDTH, Math.round(next), Math.round(window.innerWidth * 0.7)));
    setWidth(clamped);
    saveWidth(clamped);
  };
  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    const box = sheet.current?.getBoundingClientRect();
    drag.current = { start: e.clientX, width: box?.width ?? width ?? 480 };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    if (drag.current) resizeTo(drag.current.width + drag.current.start - e.clientX);
  };
  const onResizeKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const box = sheet.current?.getBoundingClientRect().width ?? width ?? 480;
    if (e.key === "ArrowLeft") { e.preventDefault(); resizeTo(box + 32); }
    if (e.key === "ArrowRight") { e.preventDefault(); resizeTo(box - 32); }
  };
  const onTabKey = (e: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const next = tabs[(index + step + tabs.length) % tabs.length];
    onOpen(next.id);
    document.getElementById(`${tabIds}-${next.id}`)?.focus();
  };

  return (
    <aside ref={sheet} id={id} className="workspace-panel" aria-label="Side panel" tabIndex={-1}
      style={width && !covers ? { width } : undefined}>
      {!covers && (
        <div className="workspace-resize" role="separator" aria-orientation="vertical" aria-label="Resize the side panel"
          tabIndex={0} aria-valuemin={MIN_WIDTH} aria-valuemax={MAX_WIDTH} aria-valuenow={width ?? undefined}
          onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={() => { drag.current = null; }}
          onKeyDown={onResizeKey} />
      )}
      <div className="workspace-panel-head">
        <div className="workspace-tabs" role="tablist" aria-label="Side panel">
          {tabs.map((t, i) => (
            <button key={t.id} id={`${tabIds}-${t.id}`} type="button" role="tab" aria-label={t.label} title={t.label} aria-selected={t.id === current.id}
              aria-controls={`${tabIds}-panel`} tabIndex={t.id === current.id ? 0 : -1}
              onClick={() => onOpen(t.id)} onKeyDown={(e) => onTabKey(e, i)}>
              <t.icon size={14} strokeWidth={STROKE} aria-hidden="true" />
              <span className="workspace-tab-label">{t.label}</span>
              {!!t.count && <span className="count" aria-hidden="true">{t.count}</span>}
            </button>
          ))}
        </div>
        <button type="button" className="icon-button" aria-label="Close the side panel" title="Close" onClick={() => onOpen(null)}>
          <X size={16} strokeWidth={STROKE} aria-hidden="true" />
        </button>
      </div>
      <div id={`${tabIds}-panel`} className="workspace-panel-body" role="tabpanel" aria-labelledby={`${tabIds}-${current.id}`}>
        {current.content}
      </div>
    </aside>
  );
}
