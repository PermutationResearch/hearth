// @vitest-environment node
import { describe, expect, it } from "vitest";
import { splitReady } from "../src/stream";

const fence = "```";

describe("a reply while it streams", () => {
  it("renders finished paragraphs and keeps the one being written as text", () => {
    expect(splitReady("First paragraph.\n\nSecond, still go")).toEqual({
      ready: "First paragraph.\n\n",
      tail: "Second, still go",
      fence: null,
    });
    expect(splitReady("Only a start"), "nothing finished yet").toEqual({ ready: "", tail: "Only a start", fence: null });
    expect(splitReady("Done.\n\n"), "a blank line ends it").toEqual({ ready: "Done.\n\n", tail: "", fence: null });
  });

  it("holds a table or list back until its block ends", () => {
    const table = "| a | b |\n|---|---|\n| 1 | 2";
    expect(splitReady(table).ready).toBe("");
    expect(splitReady(`${table} |\n\nAfter`).ready).toBe(`${table} |\n\n`);
  });

  it("treats a heading as finished at its line's end", () => {
    expect(splitReady("# Plan\nStep one is").ready).toBe("# Plan\n");
  });

  it("shows code being written as plain text, highlighted once its fence closes", () => {
    expect(splitReady(`Run:\n${fence}rust\nfn main() {\n  let x`)).toEqual({
      ready: "Run:\n",
      tail: "fn main() {\n  let x",
      fence: "rust",
    });
    const closed = `Run:\n${fence}rust\nfn main() {}\n${fence}\n`;
    expect(splitReady(closed)).toEqual({ ready: closed, tail: "", fence: null });
    // A closing marker without its newline yet still counts as open.
    expect(splitReady(`${fence}sh\nls\n${fence}`).fence).toBe("sh");
  });

  it("lets an open SVG or Mermaid fence grow with the finished part (T-D17)", () => {
    for (const text of [
      `The chart:\n${fence}svg\n<svg viewBox="0 0 10 10"><rect`,
      `${fence}mermaid\nflowchart LR\n  A --> B`,
      `${fence}\n<svg viewBox="0 0 1 1"><circle`,
    ]) {
      expect(splitReady(text), text).toEqual({ ready: text, tail: "", fence: null });
    }
  });

  it("does not mistake a fence marker still being typed for a fence", () => {
    expect(splitReady("Look:\n``")).toEqual({ ready: "", tail: "Look:\n``", fence: null });
  });
});
