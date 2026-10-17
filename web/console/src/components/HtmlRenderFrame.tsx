import { Maximize2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Dialog } from "./Dialog";
import { STROKE } from "./Glyphs";

/** The frame's height limits, as the server keeps them (renders.rs). */
export const MIN_HEIGHT = 80;
export const MAX_HEIGHT = 2000;

/** The height to show: what the page reports, up to what the agent asked
 * for, within the limits. */
export function frameHeight(requested: number, reported: number | null): number {
  const h = reported == null ? requested : Math.min(Math.ceil(reported), requested);
  return Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, h));
}

/**
 * A page an agent showed with html_render (docs/plans/console-c2-chat.md
 * C2-D3), as T3 Code shows them: in an iframe served from this origin with
 * `sandbox="allow-scripts"` and never `allow-same-origin`, so the page runs
 * in an opaque origin, and its own CSP keeps it off the network. Hearth's
 * bootstrap in the page posts its height; only messages from this frame's
 * window are read.
 */
export function HtmlRenderFrame({ id, title, height }: { id: number; title: string; height: number }) {
  const frame = useRef<HTMLIFrameElement>(null);
  const [reported, setReported] = useState<number | null>(null);
  const [big, setBig] = useState(false);
  useEffect(() => {
    function listen(e: MessageEvent) {
      if (!frame.current || e.source !== frame.current.contentWindow) return;
      const d = e.data as { hearth?: unknown; height?: unknown } | null;
      if (d?.hearth !== "render-size" || typeof d.height !== "number" || !Number.isFinite(d.height)) return;
      setReported(d.height);
    }
    window.addEventListener("message", listen);
    return () => window.removeEventListener("message", listen);
  }, []);
  const src = `/api/v1/renders/${id}`;
  return (
    <figure className="render">
      <iframe
        ref={frame}
        src={src}
        title={title}
        sandbox="allow-scripts"
        referrerPolicy="no-referrer"
        loading="lazy"
        height={frameHeight(height, reported)}
      />
      <figcaption className="picture-bar">
        <span className="picture-kind">{title}</span>
        <button
          type="button"
          className="icon-button small"
          aria-label="Open full screen"
          title="Open full screen"
          onClick={() => setBig(true)}
        >
          <Maximize2 size={13} strokeWidth={STROKE} aria-hidden="true" />
        </button>
      </figcaption>
      <Dialog open={big} onClose={() => setBig(false)} title={title} wide>
        <iframe className="render-large" src={src} title={`${title}, full screen`} sandbox="allow-scripts" referrerPolicy="no-referrer" />
      </Dialog>
    </figure>
  );
}
