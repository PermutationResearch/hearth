import type { Rendered } from "./mermaidRender";

/** How long a diagram may take before its worker is stopped. */
export const RENDER_TIMEOUT_MS = 3000;

let worker: Worker | null = null;
let nextId = 1;
const waiting = new Map<number, (r: Rendered) => void>();

function start(): Worker {
  const w = new Worker(new URL("./mermaid.worker.ts", import.meta.url), { type: "module" });
  w.onmessage = (e: MessageEvent<{ id: number } & Rendered>) => {
    const { id, ...result } = e.data;
    waiting.get(id)?.(result as Rendered);
    waiting.delete(id);
  };
  return w;
}

/** Mermaid source to SVG, in a worker (loaded the first time a diagram
 * appears). Where there are no workers (tests), on this thread. */
export async function renderMermaid(source: string): Promise<Rendered> {
  if (typeof Worker === "undefined") {
    return (await import("./mermaidRender")).renderNow(source);
  }
  worker ??= start();
  const id = nextId++;
  return new Promise<Rendered>((resolve) => {
    const timer = setTimeout(() => {
      // Stuck: stop the worker; every diagram waiting on it fails.
      worker?.terminate();
      worker = null;
      for (const done of waiting.values()) done({ error: "this diagram took too long to draw" });
      waiting.clear();
    }, RENDER_TIMEOUT_MS);
    waiting.set(id, (r) => {
      clearTimeout(timer);
      resolve(r);
    });
    worker?.postMessage({ id, source });
  });
}

/** While a diagram streams, its source up to the last complete line: Mermaid
 * is written a line at a time, so the diagram grows line by line. */
export function completeLines(source: string, closed: boolean): string {
  if (closed) return source;
  const cut = source.lastIndexOf("\n");
  return cut < 0 ? "" : source.slice(0, cut);
}
