import { type KeyboardEvent, type PointerEvent, useEffect, useRef, useState } from "react";

const KEY = "hearth.sidebar.width";
const DEFAULT = 304;
const MIN = 180;
const MAX = 480;
const COLLAPSE = 88;
const TRANSITION_MS = 180;

function savedWidth() {
  try {
    const width = Number(localStorage.getItem(KEY));
    return Number.isFinite(width) && width >= MIN && width <= MAX ? width : DEFAULT;
  } catch { return DEFAULT; }
}
function saveWidth(width: number) {
  try { localStorage.setItem(KEY, String(width)); } catch { /* Optional preference. */ }
}

/** Resize the desktop sidebar without rerendering the workspace for every pointer move. */
export function useSidebarResize(onCollapse: (keyboard: boolean) => void) {
  const [width, setWidth] = useState(savedWidth);
  const workspace = useRef<HTMLDivElement>(null);
  const drag = useRef<{ pointer: number; start: number; initial: number; current: number } | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => () => { if (timer.current !== null) clearTimeout(timer.current); }, []);

  const paint = (next: number) => workspace.current?.style.setProperty("--sidebar-width", `${next}px`);
  const commit = (next: number) => {
    const bounded = Math.round(Math.max(MIN, Math.min(MAX, window.innerWidth * .45, next)));
    paint(bounded); setWidth(bounded); saveWidth(bounded);
  };
  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || timer.current !== null) return;
    event.preventDefault();
    const initial = workspace.current?.querySelector<HTMLElement>(".sidebar")?.getBoundingClientRect().width ?? width;
    drag.current = { pointer: event.pointerId, start: event.clientX, initial, current: initial };
    event.currentTarget.setPointerCapture(event.pointerId);
  };
  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (!drag.current || drag.current.pointer !== event.pointerId) return;
    drag.current.current = Math.round(Math.max(0, Math.min(MAX, window.innerWidth * .45, drag.current.initial + event.clientX - drag.current.start)));
    paint(drag.current.current);
    event.currentTarget.setAttribute("aria-valuenow", String(drag.current.current));
  };
  const onPointerUp = (event: PointerEvent<HTMLDivElement>) => {
    const current = drag.current;
    if (!current || current.pointer !== event.pointerId) return;
    drag.current = null;
    if (current.current >= COLLAPSE) { commit(current.current); return; }
    const container = workspace.current;
    const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    if (!container || reduced) { paint(width); onCollapse(false); return; }
    container.dataset.sidebarSettling = "true";
    paint(0);
    timer.current = setTimeout(() => {
      delete container.dataset.sidebarSettling;
      paint(width);
      timer.current = null;
      onCollapse(false);
    }, TRANSITION_MS);
  };
  const onPointerCancel = (event: PointerEvent<HTMLDivElement>) => {
    if (drag.current?.pointer === event.pointerId) { drag.current = null; paint(width); event.currentTarget.setAttribute("aria-valuenow", String(width)); }
  };
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      if (width <= MIN) onCollapse(true); else commit(width - 32);
    } else if (event.key === "ArrowRight") { event.preventDefault(); commit(width + 32); }
    else if (event.key === "Home") { event.preventDefault(); onCollapse(true); }
    else if (event.key === "End") { event.preventDefault(); commit(MAX); }
  };
  return { width, workspace, onPointerDown, onPointerMove, onPointerUp, onPointerCancel, onKeyDown };
}
