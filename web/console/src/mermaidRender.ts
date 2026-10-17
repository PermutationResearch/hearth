import { type RenderOptions, render } from "pele";

/** Fixed options: a reply chooses the diagram, never how it is rendered
 * (Pele's security notes). Links and images stay off; the picture is shown
 * as an image anyway. */
const OPTIONS: RenderOptions = { links: false, images: false, limit: 50_000 };

export type Rendered = { svg: string; type: string } | { error: string };

/** Mermaid source to SVG with Pele (https://pele.run, MIT). */
export function renderNow(source: string): Rendered {
  try {
    const r = render(source, OPTIONS);
    return { svg: r.svg, type: r.type };
  } catch (e) {
    return { error: e instanceof Error ? e.message : String(e) };
  }
}
