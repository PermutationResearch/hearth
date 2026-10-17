import { renderNow } from "./mermaidRender";

// Diagrams render off the page's thread, so a diagram that takes too long can
// be stopped without freezing the console.
self.onmessage = (e: MessageEvent<{ id: number; source: string }>) => {
  self.postMessage({ id: e.data.id, ...renderNow(e.data.source) });
};
