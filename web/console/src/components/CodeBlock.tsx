import { type CSSProperties, Fragment, useEffect, useState } from "react";
import { cached, highlight } from "../highlight";
import type { Lines } from "../highlightCore";
import { CopyButton } from "./CopyButton";

/** A block of code: its language, a copy button, and Shiki's colours once
 * the worker has them (plain text until then, or if it gave up). */
export function CodeBlock({ code, lang }: { code: string; lang: string }) {
  const [lines, setLines] = useState<Lines | null>(() => cached(code, lang) ?? null);
  useEffect(() => {
    let current = true;
    setLines(cached(code, lang) ?? null);
    void highlight(code, lang).then((l) => {
      if (current) setLines(l);
    });
    return () => {
      current = false;
    };
  }, [code, lang]);
  return (
    <div className="code-block">
      <div className="code-head">
        <span className="code-lang">{lang || "text"}</span>
        <CopyButton text={code} label={`Copy the ${lang || "text"} code`} />
      </div>
      {/* Long lines scroll: a named, focusable region, so a keyboard can scroll it. */}
      <pre className="code" data-lang={lang || undefined} tabIndex={0} aria-label={`${lang || "Text"} code`}>
        <code>{lines ? <Tokens lines={lines} /> : code}</code>
      </pre>
    </div>
  );
}

function Tokens({ lines }: { lines: Lines }) {
  return (
    <>
      {lines.map((line, i) => (
        <Fragment key={i}>
          {i > 0 && "\n"}
          {line.map((t, j) => (
            <span key={j} style={tokenStyle(t.l, t.d, t.s)}>
              {t.t}
            </span>
          ))}
        </Fragment>
      ))}
    </>
  );
}

/** Colours as custom properties, set through the CSSOM (allowed by the
 * console's CSP, unlike style attributes); the stylesheet picks the one for
 * the reader's theme. */
function tokenStyle(light?: string, dark?: string, style?: number): CSSProperties | undefined {
  if (!light && !dark && !style) return undefined;
  const s: Record<string, string> = {};
  if (light) s["--l"] = light;
  if (dark) s["--d"] = dark;
  if (style && style & 1) s.fontStyle = "italic";
  if (style && style & 2) s.fontWeight = "600";
  if (style && style & 4) s.textDecoration = "underline";
  return s as CSSProperties;
}
