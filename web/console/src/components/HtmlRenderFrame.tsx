import { Maximize2 } from "lucide-react";
import { useState } from "react";
import { Dialog } from "./Dialog";
import { STROKE } from "./Glyphs";
import { useMedia } from "./useOverlay";

/** The frame's height limits, as the server keeps them (renders.rs). */
export const MIN_HEIGHT = 80;
export const MAX_HEIGHT = 2000;

/** A height within the frame's limits. Nothing in a frame reports its
 * height: a static page's was measured when it was drawn. */
export function frameHeight(requested: number): number {
  return Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, requested));
}

/** A static page may open a link in a new tab, outside the sandbox. It may
 * not run script, navigate itself or reach the console's origin; the
 * server's CSP (`script-src 'none'`) and the snapshot's cleaning say the
 * same (docs/plans/html-render-static-snapshots.md). */
export const STATIC_SANDBOX = "allow-popups allow-popups-to-escape-sandbox";

type Heights = { light?: number; dark?: number };

/** A page an agent showed. A static one (drawn once, with no network) is
 * its snapshot in the reader's colour scheme, reloaded when that changes.
 * An older one is its retained source, served as inert text in a frame
 * with no sandbox capabilities. There is no postMessage bridge either way. */
export function HtmlRenderFrame({
  id,
  title,
  height,
  isStatic = false,
  heights = {},
}: {
  id: number;
  title: string;
  height: number;
  isStatic?: boolean;
  heights?: Heights;
}) {
  const [big, setBig] = useState(false);
  const dark = useMedia("(prefers-color-scheme: dark)");
  const scheme = dark ? "dark" : "light";
  const src = isStatic
    ? `/api/v1/renders/${id}?policy=static-v1&scheme=${scheme}`
    : `/api/v1/renders/${id}?policy=inert-v1`;
  const sandbox = isStatic ? STATIC_SANDBOX : "";
  return (
    <figure className="render">
      {!isStatic && (
        <figcaption className="dim small">Historical HTML source. Interactive rendering is disabled.</figcaption>
      )}
      <iframe
        src={src}
        title={title}
        sandbox={sandbox}
        referrerPolicy="no-referrer"
        loading="lazy"
        height={frameHeight(heights[scheme] ?? height)}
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
