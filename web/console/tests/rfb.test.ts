import { expect, it } from "vitest";
import { RfbView } from "../src/desktop/rfb";

const text = (s: string) => new TextEncoder().encode(s);
const u16 = (n: number) => [n >> 8, n & 0xff];
const u32 = (n: number) => [n >>> 24, (n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff];
const i32 = (n: number) => u32(n >>> 0);

/** A desktop that has greeted, offered None, accepted, and sent its size. */
function connected(width = 4, height = 2): RfbView {
  const view = new RfbView();
  view.feed(text("RFB 003.008\n"));
  view.feed(Uint8Array.of(1, 1));
  view.feed(Uint8Array.of(...u32(0)));
  view.feed(Uint8Array.of(...u16(width), ...u16(height), ...Array.from({ length: 16 }, () => 0), ...u32(4), ...text("test")));
  return view;
}

it("answers the handshake as a shared, password-free viewer", () => {
  const view = new RfbView();
  expect(view.feed(text("RFB 003.008\n")).send).toEqual([text("RFB 003.008\n")]);
  expect(view.feed(Uint8Array.of(2, 2, 1)).send, "it picks None from what is offered").toEqual([Uint8Array.of(1)]);
  expect(view.feed(Uint8Array.of(...u32(0))).send, "ClientInit asks to share").toEqual([Uint8Array.of(1)]);
  const init = view.feed(Uint8Array.of(...u16(1280), ...u16(800), ...Array.from({ length: 16 }, () => 0), ...u32(2), ...text("hd")));
  expect(init.draw).toEqual([{ kind: "size", width: 1280, height: 800, name: "hd" }]);
  const [format, encodings, request] = init.send;
  expect(Array.from(format.subarray(0, 8)), "32 bits per pixel, true colour, little-endian").toEqual([0, 0, 0, 0, 32, 24, 0, 1]);
  expect(encodings[0], "SetEncodings").toBe(2);
  expect(Array.from(request), "a full first update").toEqual([3, 0, 0, 0, 0, 0, ...u16(1280), ...u16(800)]);
});

it("refuses a desktop that wants a password", () => {
  const view = new RfbView();
  view.feed(text("RFB 003.008\n"));
  expect(() => view.feed(Uint8Array.of(1, 2))).toThrow(/password/);
});

it("draws raw pixels as RGBA, across split frames, then asks for the next change", () => {
  const view = connected();
  // One update, one 2×1 rectangle at (1, 1): pixels are B, G, R, X.
  const update = [0, 0, ...u16(1), ...u16(1), ...u16(1), ...u16(2), ...u16(1), ...i32(0), 10, 20, 30, 0, 40, 50, 60, 0];
  const first = view.feed(Uint8Array.from(update.slice(0, 9)));
  expect(first.draw).toEqual([]);
  const rest = view.feed(Uint8Array.from(update.slice(9)));
  expect(rest.draw).toHaveLength(1);
  const [drawn] = rest.draw;
  expect(drawn.kind === "pixels" && { x: drawn.x, y: drawn.y, w: drawn.width, h: drawn.height, rgba: Array.from(drawn.rgba) })
    .toEqual({ x: 1, y: 1, w: 2, h: 1, rgba: [30, 20, 10, 255, 60, 50, 40, 255] });
  expect(rest.send, "an incremental request after the update").toEqual([Uint8Array.of(3, 1, 0, 0, 0, 0, ...u16(4), ...u16(2))]);
});

it("copies rectangles and follows a desktop resize", () => {
  const view = connected();
  const copy = view.feed(Uint8Array.of(0, 0, ...u16(2),
    ...u16(0), ...u16(0), ...u16(2), ...u16(1), ...i32(1), ...u16(2), ...u16(1),
    ...u16(0), ...u16(0), ...u16(8), ...u16(6), ...i32(-223)));
  expect(copy.draw).toEqual([
    { kind: "copy", x: 0, y: 0, width: 2, height: 1, fromX: 2, fromY: 1 },
    { kind: "size", width: 8, height: 6, name: "" },
  ]);
  expect(view.width).toBe(8);
  expect(copy.send).toEqual([Uint8Array.of(3, 1, 0, 0, 0, 0, ...u16(8), ...u16(6))]);
});

it("never sends input of its own", () => {
  const view = connected();
  // A bell and some clipboard text from the desktop: read, never answered with input.
  const out = view.feed(Uint8Array.of(2, 3, 0, 0, 0, ...u32(2), ...text("hi")));
  expect(out.send.flatMap((m) => [m[0]]).filter((t) => t === 4 || t === 5 || t === 6)).toEqual([]);
});
