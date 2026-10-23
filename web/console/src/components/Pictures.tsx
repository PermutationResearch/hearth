import { Code2, Image as ImageIcon, Maximize2 } from "lucide-react";
import { useEffect, useState } from "react";
import { completeLines, renderMermaid } from "../mermaid";
import type { Rendered } from "../mermaidRender";
import { drawable, hasMarks, svgDataUrl, svgTitle } from "../visuals";
import { CopyButton } from "./CopyButton";
import { Dialog } from "./Dialog";
import { STROKE } from "./Glyphs";

/** One SVG picture. While it streams it is redrawn at each complete tag. */
export function Drawing({ source, done }: { source: string; done: boolean }) {
  const svg = drawable(source);
  const title = svg ? svgTitle(svg) : null;
  if (!svg && done) {
    return (
      <figure className="drawing">
        <pre className="code plain">{source}</pre>
        <figcaption className="dim small">This SVG could not be drawn.</figcaption>
      </figure>
    );
  }
  return (
    <Framed
      kind="SVG"
      source={source}
      done={done}
      src={svg && hasMarks(svg) ? svgDataUrl(svg) : null}
      alt={title ?? "A drawing by the agent"}
    />
  );
}

/** A Mermaid diagram, rendered by Pele in a worker. While it streams it is
 * redrawn as each line completes, keeping the last version that rendered;
 * once done, a diagram that does not render shows its source and why. */
export function Diagram({ source, done, label }: { source: string; done: boolean; label?: string }) {
  const text = completeLines(source, done);
  const [good, setGood] = useState<{ svg: string; type: string } | null>(null);
  // Why the current text did not render; an error from an earlier, partial
  // version does not count.
  const [failed, setFailed] = useState<{ text: string; error: string } | null>(null);
  useEffect(() => {
    // While it streams, a header alone ("flowchart LR") has nothing to draw.
    const lines = text.split("\n").filter((l) => l.trim() !== "").length;
    if (lines === 0 || (!done && lines < 2)) return;
    let current = true;
    const timer = setTimeout(
      () => {
        void renderMermaid(text).then((r: Rendered) => {
          if (!current) return;
          if ("svg" in r) setGood(r);
          else setFailed({ text, error: r.error });
        });
      },
      done ? 0 : 100,
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [text, done]);
  if (done && failed?.text === text) {
    return (
      <figure className="drawing">
        <pre className="code plain">{source}</pre>
        <figcaption className="dim small">This diagram could not be drawn: {failed.error}</figcaption>
      </figure>
    );
  }
  return (
    <Framed
      kind="Mermaid"
      source={source}
      done={done}
      src={good && hasMarks(good.svg) ? svgDataUrl(good.svg) : null}
      alt={label ?? (good ? `A ${good.type} by the agent` : "A diagram by the agent")}
    />
  );
}

/** A picture in a card (C2-D7): its kind on the left; once it is done,
 * Source (in place of the picture), Copy and Expand on the right. */
function Framed({
  kind,
  source,
  done,
  src,
  alt,
}: {
  kind: string;
  source: string;
  done: boolean;
  src: string | null;
  alt: string;
}) {
  const [code, setCode] = useState(false);
  const [big, setBig] = useState(false);
  const [shown, setShown] = useState<string | null>(null);
  return (
    <figure className="drawing picture-card" aria-busy={!done}>
      <figcaption className="picture-head">
        <span className="picture-kind">
          <ImageIcon size={13} strokeWidth={STROKE} aria-hidden="true" />
          {kind.toLowerCase()}
        </span>
        {done ? (
          <span className="picture-tools">
            <button type="button" className="ghost tiny" onClick={() => setCode(!code)}>
              {code ? (
                <ImageIcon size={13} strokeWidth={STROKE} aria-hidden="true" />
              ) : (
                <Code2 size={13} strokeWidth={STROKE} aria-hidden="true" />
              )}
              {code ? "Picture" : "Source"}
            </button>
            <CopyButton text={source} label={`Copy the ${kind} source`} visible="Copy" />
            {shown && (
              <button type="button" className="icon-button small" aria-label="Expand" title="Expand" onClick={() => setBig(true)}>
                <Maximize2 size={13} strokeWidth={STROKE} aria-hidden="true" />
              </button>
            )}
          </span>
        ) : (
          <span className="picture-tools">Drawing as it is written.</span>
        )}
      </figcaption>
      <div className="picture-body">
        {code ? (
          <pre className="code plain" tabIndex={0} aria-label={`${kind} source`}>
            {source}
          </pre>
        ) : (
          <Picture src={src} alt={alt} onShown={setShown} />
        )}
      </div>
      <Dialog open={big} onClose={() => setBig(false)} title={alt} wide>
        {shown && <img className="picture-large" src={shown} alt={alt} />}
      </Dialog>
    </figure>
  );
}

/** Double-buffered: each new version loads out of sight and replaces the
 * shown one only once the browser has drawn it, so a picture never blinks
 * while it grows. A version the browser cannot draw is skipped. */
function Picture({ src, alt, onShown }: { src: string | null; alt: string; onShown: (src: string) => void }) {
  const [shown, setShown] = useState<string | null>(null);
  const [bad, setBad] = useState<string | null>(null);
  const next = src && src !== shown && src !== bad ? src : null;
  return (
    <>
      {shown ? <img src={shown} alt={alt} /> : <p className="dim small">Drawing…</p>}
      {next && (
        <img
          src={next}
          alt=""
          hidden
          onLoad={() => {
            setShown(next);
            onShown(next);
          }}
          onError={() => setBad(next)}
        />
      )}
    </>
  );
}
