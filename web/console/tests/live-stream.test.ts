import { describe, expect, it, vi } from "vitest";
import { createDeltaBuffer } from "../src/live-stream";

describe("streamed reply coalescing", () => {
  it("delivers one frame for many deltas, in order", () => {
    const frames: (() => void)[] = [];
    const emitted: string[] = [];
    const buffer = createDeltaBuffer((flush) => frames.push(flush), (text) => emitted.push(text));

    buffer.push("Hel");
    buffer.push("lo, ");
    buffer.push("world");
    expect(emitted).toEqual([]);
    expect(frames).toHaveLength(1);

    frames.shift()!();
    expect(emitted).toEqual(["Hello, world"]);
    expect(frames).toHaveLength(0);
  });

  it("drains buffered text before an event that ends the reply", () => {
    const frames: (() => void)[] = [];
    const emitted: string[] = [];
    const buffer = createDeltaBuffer((flush) => frames.push(flush), (text) => emitted.push(text));

    buffer.push("Done");
    buffer.flush();
    expect(emitted).toEqual(["Done"]);
    // The queued frame must not deliver the same text twice.
    frames.shift()!();
    expect(emitted).toEqual(["Done"]);
  });

  it("drops buffered text and queued frames when disposed", () => {
    const frames: (() => void)[] = [];
    const emitted = vi.fn();
    const buffer = createDeltaBuffer((flush) => frames.push(flush), emitted);

    buffer.push("stale");
    buffer.dispose();
    frames.shift()!();
    buffer.push("later");
    expect(emitted).not.toHaveBeenCalled();
  });
});
