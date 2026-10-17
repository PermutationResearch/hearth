import { splitReady } from "../stream";
import { Markdown } from "./Markdown";

/** An agent's reply: Markdown, with code highlighted and pictures drawn
 * (SVG blocks, and Mermaid diagrams through Pele). While it streams, the
 * finished blocks are rendered and the one being written is plain text; a
 * picture grows as it is written (C2-D4). */
export function AgentText({ text, streaming = false }: { text: string; streaming?: boolean }) {
  if (!streaming) return <Markdown text={text} />;
  const { ready, tail, fence } = splitReady(text);
  return (
    <>
      {ready.trim() !== "" && <Markdown text={ready} open />}
      {tail &&
        (fence !== null ? (
          <pre className="code plain writing">{tail}</pre>
        ) : (
          <p className="md-tail">{tail}</p>
        ))}
    </>
  );
}
