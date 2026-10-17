import { createContext, useContext } from "react";
import ReactMarkdown, { type Components, type ExtraProps } from "react-markdown";
import remarkGfm from "remark-gfm";
import { isSvg, segments } from "../visuals";
import { CodeBlock } from "./CodeBlock";
import { Diagram, Drawing } from "./Pictures";

/**
 * An agent's reply as Markdown (docs/plans/console-c2-chat.md C2-D2), as
 * T3 Code renders its chat: react-markdown with GitHub's extensions (tables,
 * task lists, strikethrough, autolinks). Raw HTML in a reply is shown as the
 * text it is, never parsed: react-markdown turns it into text (there is no
 * rehype-raw here, and no skipHtml, which would drop it). Fenced code is highlighted; ```svg and
 * ```mermaid fences are drawn.
 *
 * `open`: the reply is still streaming, so its last fence may be unclosed;
 * a picture there keeps growing.
 */
export function Markdown({ text, open = false }: { text: string; open?: boolean }) {
  const last = segments(text).at(-1);
  const tail = { open: open && last?.kind === "code" && !last.closed, end: text.trimEnd().length };
  return (
    <Tail.Provider value={tail}>
      <div className="md">
        <ReactMarkdown remarkPlugins={[remarkGfm]} components={components}>
          {text}
        </ReactMarkdown>
      </div>
    </Tail.Provider>
  );
}

/** Whether the reply's last fence is still open, and where the reply ends:
 * a block that reaches the end of a streaming reply is still being written. */
const Tail = createContext({ open: false, end: 0 });

type Element = NonNullable<ExtraProps["node"]>;

/** Fenced code: drawn, or highlighted. */
function Pre({ node }: ExtraProps) {
  const tail = useContext(Tail);
  const code = node?.children.find((c): c is Element => c.type === "element" && c.tagName === "code");
  const classes = code?.properties.className;
  const lang =
    (Array.isArray(classes) ? classes : [])
      .map(String)
      .find((c) => c.startsWith("language-"))
      ?.slice("language-".length)
      .toLowerCase() ?? "";
  const source = textOf(code).replace(/\n$/, "");
  const done = !(tail.open && (node?.position?.end.offset ?? 0) >= tail.end);
  if (isSvg({ kind: "code", lang, code: source, closed: done })) {
    return <Drawing source={source} done={done} />;
  }
  if (lang === "mermaid") return <Diagram source={source} done={done} />;
  return <CodeBlock code={source} lang={lang} />;
}

/** One set for every reply: a new set each render would remount every
 * block, and a growing picture would lose what it had drawn. */
const components: Components = {
  pre: Pre,
  table: ({ children }) => (
    <div className="md-table" role="region" aria-label="Table" tabIndex={0}>
      <table>{children}</table>
    </div>
  ),
  a: ({ href, children }) => (
    <a href={href} target="_blank" rel="noreferrer noopener">
      {children}
    </a>
  ),
  // Images in a reply are not loaded: a link to them instead.
  img: ({ src, alt }) =>
    typeof src === "string" && src ? (
      <a href={src} target="_blank" rel="noreferrer noopener">
        {alt ? `Image: ${alt}` : "An image"}
      </a>
    ) : null,
};

type Node = { type: string; value?: string; children?: Node[] };

function textOf(node: unknown): string {
  const n = node as Node | undefined;
  if (!n) return "";
  if (n.type === "text") return n.value ?? "";
  return (n.children ?? []).map(textOf).join("");
}

