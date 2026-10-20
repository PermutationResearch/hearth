import { parseDiff } from "./diff";

self.onmessage = (event: MessageEvent<string>) => {
  try {
    const files = parseDiff(event.data);
    if (files.length !== 1) throw new Error("The captured patch could not be read as one file.");
    self.postMessage({ file: files[0] });
  } catch (error) {
    self.postMessage({ error: error instanceof Error ? error.message : String(error) });
  }
};
