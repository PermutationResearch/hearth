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
 * bootstrap in the page posts its height and the links the reader clicks;
 * only messages from this frame's window (or its full-screen copy) are read.
 * The frame is borderless on the thread, as T3's is (C2-D7).
 */
export function HtmlRenderFrame({ id, title, height }: { id: number; title: string; height: number }) {
  const frame = useRef<HTMLIFrameElement>(null);
  const large = useRef<HTMLIFrameElement>(null);
  const [reported, setReported] = useState<number | null>(null);
  const [big, setBig] = useState(false);
  useEffect(() => {
    function listen(e: MessageEvent) {
      const own = frame.current && e.source === frame.current.contentWindow;
      const enlarged = large.current && e.source === large.current.contentWindow;
      if (!own && !enlarged) return;
      const url = linkToOpen(e.data);
      if (url) {
        window.open(url, "_blank", "noopener,noreferrer");
        return;
      }
      const d = e.data as { hearth?: unknown; height?: unknown } | null;
      if (!own || d?.hearth !== "render-size" || typeof d.height !== "number" || !Number.isFinite(d.height)) return;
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
          ref={large}
          className="render-large"
          src={src}
          title={`${title}, full screen`}
          sandbox="allow-scripts"
          referrerPolicy="no-referrer"
        />
      </Dialog>
    </figure>
  );
}

/** The link a page asks the console to open, if `data` is Hearth's
 * open-link message for an http(s) URL. The page cannot navigate itself. */
export function linkToOpen(data: unknown): string | null {
  const d = data as { hearth?: unknown; url?: unknown } | null;
  if (!d || d.hearth !== "open-link" || typeof d.url !== "string") return null;
  try {
    const url = new URL(d.url);
    return url.protocol === "https:" || url.protocol === "http:" ? url.href : null;
  } catch {
    return null;
  }
}
