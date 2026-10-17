/**
 * A reply while it streams (docs/plans/console-c2-chat.md C2-D4). Like T3
 * Code's default mode, finished blocks (paragraphs, headings, lists, closed
 * code fences) are rendered as Markdown; the block still being written is
 * shown as plain text, so half-written Markdown never flickers through a
 * table or a list. An SVG or Mermaid fence still open is the exception: it
 * belongs to the finished part, so its picture grows as it is written
 * (T-D17).
 */

export interface Split {
  /** Markdown made of finished blocks (and an open picture fence). */
  ready: string;
  /** The block being written, as plain text: prose, or the body of a code
   * fence still open. */
  tail: string;
  /** Set when the tail is an open code fence: its language. */
  fence: string | null;
}

const OPEN = /^ {0,3}(`{3,}|~{3,})\s*([\w+#.-]*)[^`]*$/;
const HEADING = /^ {0,3}#{1,6}(\s|$)/;

function picture(lang: string, body: string): boolean {
  if (lang === "svg" || lang === "mermaid") return true;
  return (lang === "" || lang === "xml") && /^\s*<svg[\s>]/.test(body);
}

export function splitReady(text: string): Split {
  const lines = text.split("\n");
  // Where the last finished block ends: after a blank line, a heading or a
  // closing fence; or where a fence opens (a fence ends the paragraph
  // before it).
  let boundary = 0;
  let offset = 0;
  let fence: { mark: string; lang: string; start: number; body: number } | null = null;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    // The last line has no newline yet: it may still be part of a fence
    // marker or a heading being written.
    const whole = i < lines.length - 1;
    const next = offset + line.length + 1;
    if (fence) {
      const close = new RegExp(`^ {0,3}${fence.mark[0] === "`" ? "`" : "~"}{${fence.mark.length},}\\s*$`);
      if (whole && close.test(line)) {
        fence = null;
        boundary = next;
      }
    } else if (whole) {
      const open = OPEN.exec(line);
      if (open) {
        boundary = offset;
        fence = { mark: open[1], lang: open[2].toLowerCase(), start: offset, body: next };
      } else if (line.trim() === "" || HEADING.test(line)) {
        boundary = next;
      }
    }
    offset = next;
  }
  if (fence) {
    const body = text.slice(fence.body);
    if (picture(fence.lang, body)) return { ready: text, tail: "", fence: null };
    return { ready: text.slice(0, fence.start), tail: body, fence: fence.lang };
  }
  const tail = text.slice(boundary);
  if (tail.trim() === "") return { ready: text, tail: "", fence: null };
  return { ready: text.slice(0, boundary), tail, fence: null };
}
