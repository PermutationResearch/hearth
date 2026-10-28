import { Maximize2 } from "lucide-react";
import { type RefObject, useEffect, useRef, useState } from "react";
import type { RenderSize } from "../threads";
import { Dialog } from "./Dialog";
import { STROKE } from "./Glyphs";
import { useMedia } from "./useOverlay";

/** The frame's height limits, as the server keeps them (renders.rs). */
export const MIN_HEIGHT = 80;
export const MAX_HEIGHT = 2000;

/** The desktop width a page is drawn at (renders.rs `WIDTHS`). */
export const DESKTOP_WIDTH = 728;

/** A height within the frame's limits. Nothing in a frame reports its
 * height: a static page's was measured when it was drawn. */
export function frameHeight(requested: number): number {
  return Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, requested));
}

/** The drawing to show in a frame `available` pixels wide: the widest that
 * fits, or the narrowest when none does. Before the frame is measured, the
 * desktop's. */
export function drawnWidth(available: number, widths: number[]): number {
  if (widths.length === 0) return DESKTOP_WIDTH;
  if (available <= 0) return Math.max(...widths);
  const fit = widths.filter((w) => w <= available);
  return fit.length > 0 ? Math.max(...fit) : Math.min(...widths);
}

/** A static page may open a link in a new tab, outside the sandbox. It may
 * not run script, navigate itself or reach the console's origin; the
 * server's CSP (`script-src 'none'`) and the snapshot's cleaning say the
 * same (docs/plans/html-render-static-snapshots.md). */
export const STATIC_SANDBOX = "allow-popups allow-popups-to-escape-sandbox";

/** How wide `element` is, kept current. 0 until measured. */
function useWidth(element: RefObject<HTMLElement | null>): number {
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const el = element.current;
    if (!el) return;
    setWidth(el.getBoundingClientRect().width);
    if (typeof ResizeObserver !== "function") return;
    const observer = new ResizeObserver(() => setWidth(el.getBoundingClientRect().width));
    observer.observe(el);
    return () => observer.disconnect();
  }, [element]);
  return width;
}

/** A page an agent showed. A static one (drawn once, with no network) is
 * its snapshot in the reader's colour scheme, at the drawn width that fits
 * the frame, reloaded when either changes. An older one is its retained
 * source, served as inert text in a frame with no sandbox capabilities.
 * There is no postMessage bridge either way. */
export function HtmlRenderFrame({
  id,
  title,
  height,
  isStatic = false,
  sizes = [],
}: {
  id: number;
  title: string;
  height: number;
  isStatic?: boolean;
  sizes?: RenderSize[];
}) {
  const [big, setBig] = useState(false);
  const figure = useRef<HTMLElement>(null);
  const available = useWidth(figure);
  const dark = useMedia("(prefers-color-scheme: dark)");
  const scheme = dark ? "dark" : "light";
  const width = drawnWidth(available, [...new Set(sizes.map((s) => s.width))]);
  const drawn = sizes.find((s) => s.scheme === scheme && s.width === width);
  const src = isStatic
    ? `/api/v1/renders/${id}?policy=static-v1&scheme=${scheme}&width=${width}`
    : `/api/v1/renders/${id}?policy=inert-v1`;
  const sandbox = isStatic ? STATIC_SANDBOX : "";
  return (
    <figure className="render" ref={figure}>
      {!isStatic && (
        <figcaption className="dim small">Historical HTML source. Interactive rendering is disabled.</figcaption>
      )}
      <iframe
        src={src}
        title={title}
        sandbox={sandbox}
        referrerPolicy="no-referrer"
        loading="lazy"
        height={frameHeight(drawn?.height ?? height)}
      />
      <button
        type="button"
        className="icon-button render-expand"
        aria-label="Open full screen"
        title="Open full screen"
        onClick={() => setBig(true)}
      >
        <Maximize2 size={14} strokeWidth={STROKE} aria-hidden="true" />
      </button>
      <Dialog open={big} onClose={() => setBig(false)} title={title} wide>
        <iframe
          className="render-large"
          src={src}
          title={`${title}, full screen`}
          sandbox={sandbox}
          referrerPolicy="no-referrer"
        />
      </Dialog>
    </figure>
  );
}
