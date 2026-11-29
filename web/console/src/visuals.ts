import { closesFence } from "./markdownFence";

/**
 * Pictures in the agent's replies: fenced ```svg blocks are drawn, and drawn
 * as they stream (the T3 Chat idea): the source written so far is closed into
 * a well-formed document at the last complete tag, so the picture grows while
 * the model writes it.
 *
 * Drawn as an image (`<img src="data:image/svg+xml,…">`), never as inline DOM:
 * a browser runs no scripts and loads nothing external for an SVG image, so a
 * reply cannot run code in the console or call out of it, and nothing has to
 * be sanitized. The console's CSP already allows `data:` images.
 */

export type Segment =
  | { kind: "text"; text: string }
  | { kind: "code"; lang: string; code: string; closed: boolean };

/** The longest SVG source drawn; anything bigger is shown as code. */
export const MAX_SVG_BYTES = 200_000;

const OPEN_FENCE = /^ {0,3}(`{3,}|~{3,})\s*([\w+-]*)[^`]*$/;
const SVG_PREFIX = /^\s*<svg[\s>]/;
const SVG_START = /<svg[\s>]/i;
const TAG_NAME = /^([\w:.-]+)/;
const PARTIAL_ENTITY = /&[#\w]*$/;
const SVG_NAMESPACE = /^<svg[^>]*\sxmlns=/i;
const SVG_OPEN = /^<svg/i;
const SVG_MARK = /<(rect|circle|ellipse|line|polyline|polygon|path|text|image|use)[\s/>]/i;
const SVG_TITLE = /<title[^>]*>([^<]{1,300})<\/title>/i;

/** Split a reply into text and fenced code blocks. A block still open at the
 * end (the model is writing it) has `closed: false`. */
export function segments(text: string): Segment[] {
  const out: Segment[] = [];
  const lines = text.split("\n");
  let prose: string[] = [];
  let i = 0;
  const flush = () => {
    if (prose.length) out.push({ kind: "text", text: prose.join("\n") });
    prose = [];
  };
  while (i < lines.length) {
    const open = OPEN_FENCE.exec(lines[i]);
    if (!open) {
      prose.push(lines[i]);
      i += 1;
      continue;
    }
    flush();
    const fence = open[1];
    const lang = open[2].toLowerCase();
    const body: string[] = [];
    i += 1;
    let closed = false;
    while (i < lines.length) {
      if (closesFence(lines[i], fence)) {
        closed = true;
        i += 1;
        break;
      }
      body.push(lines[i]);
      i += 1;
    }
    out.push({ kind: "code", lang, code: body.join("\n"), closed });
  }
  flush();
  return out;
}

/** Whether a block is a picture to draw. */
export function isSvg(seg: Segment): boolean {
  if (seg.kind !== "code") return false;
  if (seg.lang === "svg") return true;
  return (seg.lang === "" || seg.lang === "xml") && SVG_PREFIX.test(seg.code);
}

/**
 * A well-formed SVG document from what has been written so far: the source up
 * to its last complete tag, with every element still open closed in order.
 * Null until the opening `<svg …>` tag is complete, or when the source is too
 * big or not SVG.
 */
export function drawable(source: string): string | null {
  if (source.length > MAX_SVG_BYTES) return null;
  const start = source.search(SVG_START);
  if (start < 0) return null;
  const src = source.slice(start);
  const stack: string[] = [];
  let end = 0; // the end of the last complete construct
  let i = 0;
  while (i < src.length) {
    const lt = src.indexOf("<", i);
    if (lt < 0) {
      end = src.length;
      break;
    }
    // Text before the tag is complete as far as it goes.
    if (lt > i) end = lt;
    if (src.startsWith("<!--", lt)) {
      const close = src.indexOf("-->", lt + 4);
      if (close < 0) break;
      i = end = close + 3;
      continue;
    }
    if (src.startsWith("<![CDATA[", lt)) {
      const close = src.indexOf("]]>", lt + 9);
      if (close < 0) break;
      i = end = close + 3;
      continue;
    }
    const gt = tagEnd(src, lt + 1);
    if (gt < 0) break; // a tag still being written
    const tag = src.slice(lt + 1, gt);
    i = gt + 1;
    if (tag.startsWith("?") || tag.startsWith("!")) {
      end = i;
      continue;
    }
    if (tag.startsWith("/")) {
      const name = tag.slice(1).trim();
      const at = stack.lastIndexOf(name);
      if (at >= 0) stack.length = at;
      end = i;
      if (stack.length === 0) break; // the root closed: the picture is done
      continue;
    }
    const name = TAG_NAME.exec(tag)?.[1];
    if (!name) break;
    if (!tag.trimEnd().endsWith("/")) stack.push(name);
    end = i;
  }
  if (stack.length === 0 && end === 0) return null;
  let doc = src.slice(0, end);
  // Text cut inside an entity (`&am`) would make the document invalid.
  doc = doc.replace(PARTIAL_ENTITY, "");
  for (let k = stack.length - 1; k >= 0; k--) doc += `</${stack[k]}>`;
  if (!SVG_NAMESPACE.test(doc)) doc = doc.replace(SVG_OPEN, '<svg xmlns="http://www.w3.org/2000/svg"');
  return doc;
}

/** Where a tag that starts at `from` (just after `<`) ends: its `>`, outside
 * quoted attribute values. -1 while it is still being written. */
function tagEnd(src: string, from: number): number {
  let quote: string | null = null;
  for (let k = from; k < src.length; k++) {
    const c = src[k];
    if (quote) {
      if (c === quote) quote = null;
    } else if (c === '"' || c === "'") {
      quote = c;
    } else if (c === ">") {
      return k;
    }
  }
  return -1;
}

/** Whether a version has something to see yet: a shape, a line or text,
 * not only the root and its title. */
export function hasMarks(svg: string): boolean {
  return SVG_MARK.test(svg);
}

/** The picture as an image source. */
export function svgDataUrl(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

/** A text alternative: the drawing's own <title>, if it has one. */
export function svgTitle(svg: string): string | null {
  const m = SVG_TITLE.exec(svg);
  return m ? m[1].trim() || null : null;
}
