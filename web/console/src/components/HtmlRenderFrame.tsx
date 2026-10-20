import { Maximize2 } from "lucide-react";
import { useState } from "react";
import { Dialog } from "./Dialog";
import { STROKE } from "./Glyphs";

/** The frame's height limits, as the server keeps them (renders.rs). */
export const MIN_HEIGHT = 80;
export const MAX_HEIGHT = 2000;

/** Retained source has no active sizing script. */
export function frameHeight(requested: number): number {
  return Math.min(MAX_HEIGHT, Math.max(MIN_HEIGHT, requested));
}

/** Historical html_render records remain readable as plain source. The
 * server serves text/plain with an inert CSP, and neither frame grants any
 * sandbox capabilities. The policy URL avoids old immutable HTML responses.
 * There is no postMessage bridge; active HTML rendering is disabled. */
export function HtmlRenderFrame({ id, title, height }: { id: number; title: string; height: number }) {
  const [big, setBig] = useState(false);
  const src = `/api/v1/renders/${id}?policy=inert-v1`;
  return (
    <figure className="render">
      <figcaption className="dim small">Historical HTML source. Interactive rendering is disabled.</figcaption>
      <iframe
        src={src}
        title={title}
        sandbox=""
        referrerPolicy="no-referrer"
        loading="lazy"
        height={frameHeight(height)}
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
          sandbox=""
          referrerPolicy="no-referrer"
        />
      </Dialog>
    </figure>
  );
}
