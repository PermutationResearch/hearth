import { useEffect, useState } from "react";
import { completeLines, renderMermaid } from "../mermaid";
import type { Rendered } from "../mermaidRender";
import { drawable, hasMarks, isSvg, segments, svgDataUrl, svgTitle } from "../visuals";

/** An agent's reply: prose as written, code blocks as code, and pictures
 * drawn (SVG blocks, and Mermaid diagrams through Pele), growing while the
 * reply streams. */
export function AgentText({ text, streaming = false }: { text: string; streaming?: boolean }) {
  return (
    <>
      {segments(text).map((seg, i) => {
        if (seg.kind === "text") {
          return seg.text.trim() === "" ? null : (
            <span key={i} className="j-prose">
              {seg.text}
            </span>
          );
        }
        if (isSvg(seg)) return <Drawing key={i} source={seg.code} done={seg.closed || !streaming} />;
        if (seg.lang === "mermaid") return <Diagram key={i} source={seg.code} done={seg.closed || !streaming} />;
        return (
          <pre key={i} className="output small" data-lang={seg.lang || undefined}>
            {seg.code}
          </pre>
        );
      })}
    </>
  );
}

/** One picture. While it streams it is redrawn at each complete tag. */
function Drawing({ source, done }: { source: string; done: boolean }) {
  const svg = drawable(source);
  const title = svg ? svgTitle(svg) : null;
  if (!svg && done) {
    return (
      <figure className="drawing">
        <pre className="output small">{source}</pre>
        <figcaption className="dim small">This SVG could not be drawn.</figcaption>
      </figure>
    );
  }
  return (
    <figure className="drawing" aria-busy={!done}>
      <Picture src={svg && hasMarks(svg) ? svgDataUrl(svg) : null} alt={title ?? "A drawing by the agent"} />
      <figcaption className="dim small">
        {!done && "Drawing as it is written. "}
        <details>
          <summary>SVG source</summary>
          <pre className="output small">{source}</pre>
        </details>
      </figcaption>
    </figure>
  );
}

/** Double-buffered: each new version loads out of sight and replaces the
 * shown one only once the browser has drawn it, so a picture never blinks
 * while it grows. A version the browser cannot draw is skipped. */
function Picture({ src, alt }: { src: string | null; alt: string }) {
  const [shown, setShown] = useState<string | null>(null);
  const [bad, setBad] = useState<string | null>(null);
  const next = src && src !== shown && src !== bad ? src : null;
  return (
    <>
      {shown ? <img src={shown} alt={alt} /> : <p className="dim small">Drawing…</p>}
      {next && <img src={next} alt="" hidden onLoad={() => setShown(next)} onError={() => setBad(next)} />}
    </>
  );
}

/** A Mermaid diagram, rendered by Pele in a worker. While it streams it is
 * redrawn as each line completes, keeping the last version that rendered;
 * once done, a diagram that does not render shows its source and why. */
function Diagram({ source, done }: { source: string; done: boolean }) {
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
        <pre className="output small">{source}</pre>
        <figcaption className="dim small">This diagram could not be drawn: {failed.error}</figcaption>
      </figure>
    );
  }
  return (
    <figure className="drawing" aria-busy={!done}>
      <Picture
        src={good && hasMarks(good.svg) ? svgDataUrl(good.svg) : null}
        alt={good ? `A ${good.type} by the agent` : "A diagram by the agent"}
      />
      <figcaption className="dim small">
        {!done && "Drawing as it is written. "}
        <details>
          <summary>Mermaid source</summary>
          <pre className="output small">{source}</pre>
        </details>
      </figcaption>
    </figure>
  );
}
