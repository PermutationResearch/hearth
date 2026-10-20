import { type RefObject, useEffect, useRef, useState } from "react";

const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** Whether a media query matches, kept current. False where the browser (or
 * a test DOM) has no matchMedia. */
export function useMedia(query: string): boolean {
  const get = () => typeof window.matchMedia === "function" && window.matchMedia(query).matches;
  const [matches, setMatches] = useState(get);
  useEffect(() => {
    if (typeof window.matchMedia !== "function") return;
    const list = window.matchMedia(query);
    const update = () => setMatches(list.matches);
    update();
    list.addEventListener("change", update);
    return () => list.removeEventListener("change", update);
  }, [query]);
  return matches;
}

/** A sheet that covers the page on a small screen behaves as a modal while
 * `active`: the rest of the page is inert (unreachable by Tab, pointer and
 * assistive technology), focus moves into the sheet, Escape closes it, and
 * focus goes back to what had it, usually the button that opened it. */
export function useOverlay(
  active: boolean,
  sheet: RefObject<HTMLElement | null>,
  background: RefObject<HTMLElement | null>,
  onClose: () => void,
) {
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (!active) return;
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const back = background.current;
    back?.setAttribute("inert", "");
    const s = sheet.current;
    (s?.querySelector<HTMLElement>(FOCUSABLE) ?? s)?.focus();
    const onKey = (e: KeyboardEvent) => {
      // A dialog opened from the sheet closes first, by itself.
      if (e.key !== "Escape" || e.defaultPrevented || document.querySelector("dialog[open]")) return;
      e.preventDefault();
      close.current();
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      back?.removeAttribute("inert");
      if (before?.isConnected) before.focus();
    };
  }, [active, sheet, background]);
}
