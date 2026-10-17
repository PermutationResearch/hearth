import { highlightNow } from "./highlightCore";

// Code is highlighted off the page's thread, so a grammar that backtracks
// for too long can be stopped without freezing the console.
self.onmessage = (e: MessageEvent<{ id: number; code: string; lang: string }>) => {
  const { id, code, lang } = e.data;
  highlightNow(code, lang).then(
    (lines) => self.postMessage({ id, lines }),
    () => self.postMessage({ id, lines: null }),
  );
};
