import type { Lines } from "./highlightCore";
import { language } from "./languages";

/** How long one block may take before the worker is stopped and the block
 * stays plain text (C2-D2). */
export const HIGHLIGHT_TIMEOUT_MS = 2000;

/** Blocks already highlighted, newest last. A thread shows the same block
 * again on every render, and each reply as it streams. */
const cache = new Map<string, Lines | null>();
const CACHE_SIZE = 200;

let worker: Worker | null = null;
let nextId = 1;
const waiting = new Map<number, (lines: Lines | null) => void>();

function start(): Worker {
  const w = new Worker(new URL("./highlight.worker.ts", import.meta.url), { type: "module" });
  w.onmessage = (e: MessageEvent<{ id: number; lines: Lines | null }>) => {
    waiting.get(e.data.id)?.(e.data.lines);
    waiting.delete(e.data.id);
  };
  return w;
}

function remember(key: string, lines: Lines | null) {
  cache.delete(key);
  cache.set(key, lines);
  if (cache.size > CACHE_SIZE) cache.delete(cache.keys().next().value as string);
}

/** A block's tokens, already known (undefined when not yet asked). */
export function cached(code: string, lang: string): Lines | null | undefined {
  return cache.get(`${lang}\n${code}`);
}

/** Highlight a block: null for a language Hearth does not highlight, or
 * when it took too long. In a worker (loaded the first time code appears);
 * where there are no workers (tests), on this thread. */
export async function highlight(code: string, lang: string): Promise<Lines | null> {
  if (!language(lang)) return null;
  const key = `${lang}\n${code}`;
  if (cache.has(key)) return cache.get(key) ?? null;
  let lines: Lines | null;
  if (typeof Worker === "undefined") {
    lines = await (await import("./highlightCore")).highlightNow(code, lang).catch(() => null);
  } else {
    worker ??= start();
    const id = nextId++;
    lines = await new Promise<Lines | null>((resolve) => {
      const timer = setTimeout(() => {
        // Stuck: stop the worker; every block waiting on it stays plain.
        worker?.terminate();
        worker = null;
        for (const done of waiting.values()) done(null);
        waiting.clear();
      }, HIGHLIGHT_TIMEOUT_MS);
      waiting.set(id, (l) => {
        clearTimeout(timer);
        resolve(l);
      });
      worker?.postMessage({ id, code, lang });
    });
  }
  remember(key, lines);
  return lines;
}
