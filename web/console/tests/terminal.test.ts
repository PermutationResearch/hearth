import { describe, expect, it, vi } from "vitest";
import {
  KEY_BAR,
  type SocketLike,
  type Status,
  type TermLike,
  bridge,
  clampSize,
  endReason,
  mirrorInlineStyles,
  terminalUrl,
} from "../src/terminal";

function fakeSocket() {
  const sent: (string | Uint8Array)[] = [];
  const socket: SocketLike & { sent: typeof sent; closed?: [number?, string?] } = {
    binaryType: "blob",
    readyState: 0,
    sent,
    send: (d) => {
      sent.push(typeof d === "string" ? d : new Uint8Array((d as Uint8Array).buffer.slice(0)));
    },
    close(code, reason) {
      this.closed = [code, reason];
    },
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
  };
  return socket;
}

function fakeTerm() {
  const written: (Uint8Array | string)[] = [];
  let data: ((s: string) => void) | undefined;
  let binary: ((s: string) => void) | undefined;
  const term: TermLike & { written: typeof written; type(s: string): void; report(s: string): void } = {
    written,
    write: (d) => void written.push(d),
    onData: (l) => ((data = l), { dispose: () => (data = undefined) }),
    onBinary: (l) => ((binary = l), { dispose: () => (binary = undefined) }),
    type: (s) => data?.(s),
    report: (s) => binary?.(s),
  };
  return term;
}

const text = (b: string | Uint8Array) => (typeof b === "string" ? b : new TextDecoder().decode(b));

describe("terminal URL", () => {
  it("follows the page's scheme and encodes names", () => {
    expect(terminalUrl({ protocol: "https:", host: "hearth.example.org" }, "acme", "dev box", 120, 40)).toBe(
      "wss://hearth.example.org/api/v1/teams/acme/machines/dev%20box/terminal?cols=120&rows=40",
    );
    expect(terminalUrl({ protocol: "http:", host: "127.0.0.1:5173" }, "a", "b", 80, 24)).toMatch(/^ws:\/\/127\.0\.0\.1:5173\//);
  });
  it("keeps sizes in the server's bounds", () => {
    expect(clampSize(0, 0)).toEqual({ cols: 10, rows: 2 });
    expect(clampSize(9999, 9999)).toEqual({ cols: 500, rows: 300 });
    expect(clampSize(100.7, NaN)).toEqual({ cols: 100, rows: 2 });
  });
});

describe("bridge", () => {
  it("relays output, input as UTF-8 bytes, and only real size changes", () => {
    const term = fakeTerm();
    const socket = fakeSocket();
    const statuses: Status[] = [];
    const link = bridge(term, socket, (s) => statuses.push(s));
    expect(socket.binaryType).toBe("arraybuffer");
    term.type("before open");
    link.resize(100, 30);
    expect(socket.sent).toEqual([]);
    socket.readyState = 1;
    socket.onopen?.(new Event("open"));
    term.type("ls é\r");
    expect(text(socket.sent[0])).toBe("ls é\r");
    expect(socket.sent[0]).toBeInstanceOf(Uint8Array);
    term.report("\x1b[M\xff");
    expect(Array.from(socket.sent[1] as Uint8Array)).toEqual([0x1b, 0x5b, 0x4d, 0xff]);
    link.resize(100, 30);
    link.resize(100, 30);
    link.resize(132, 41);
    expect(socket.sent.slice(2)).toEqual([
      '{"type":"resize","cols":100,"rows":30}',
      '{"type":"resize","cols":132,"rows":41}',
    ]);
    const out = new TextEncoder().encode("hello\r\n");
    socket.onmessage?.(new MessageEvent("message", { data: out.buffer }));
    socket.onmessage?.(new MessageEvent("message", { data: "ignored text" }));
    socket.onclose?.(new CloseEvent("close", { code: 1000 }));
    expect(term.written.map(text)).toEqual(["hello\r\n"]);
    expect(statuses.map((s) => s.kind)).toEqual(["connecting", "open", "ended"]);
    link.dispose();
    expect(socket.closed).toEqual([1000, "closed"]);
    term.type("after");
    expect(socket.sent).toHaveLength(4);
  });

  it("batches split bytes in order and delivers a small burst after four milliseconds", () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const socket = fakeSocket();
      socket.readyState = 1;
      const link = bridge(term, socket, () => {});
      const send = (bytes: number[]) => socket.onmessage?.(new MessageEvent("message", { data: new Uint8Array(bytes).buffer }));
      send([0x1b, 0x50, 0x71, 0xc3]);
      send([0xa9, 0x1b, 0x5c]);
      term.type("x");
      expect(text(socket.sent[0])).toBe("x");
      vi.advanceTimersByTime(3);
      expect(term.written).toHaveLength(0);
      vi.advanceTimersByTime(1);
      expect(term.written).toHaveLength(1);
      expect(Array.from(term.written[0] as Uint8Array)).toEqual([0x1b, 0x50, 0x71, 0xc3, 0xa9, 0x1b, 0x5c]);
      link.dispose();
    } finally { vi.useRealTimers(); }
  });

  it("flushes at the byte and frame limits, including an oversized frame", () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const socket = fakeSocket();
      const link = bridge(term, socket, () => {});
      const send = (data: Uint8Array) => socket.onmessage?.(new MessageEvent("message", { data: data.buffer }));
      for (let i = 0; i < 128; i++) send(new Uint8Array([i]));
      expect(term.written).toHaveLength(1);
      expect(Array.from(term.written[0] as Uint8Array)).toEqual(Array.from({ length: 128 }, (_, i) => i));
      send(new Uint8Array(32768).fill(3));
      send(new Uint8Array(32768).fill(4));
      expect((term.written[1] as Uint8Array).length).toBe(65536);
      expect((term.written[1] as Uint8Array)[32767]).toBe(3);
      expect((term.written[1] as Uint8Array)[32768]).toBe(4);
      send(new Uint8Array(10).fill(1));
      send(new Uint8Array(65536).fill(2));
      expect(term.written.map((x) => (x as Uint8Array).length)).toEqual([128, 65536, 10, 65536]);
      vi.runAllTimers();
      expect(term.written).toHaveLength(4);
      link.dispose();
    } finally { vi.useRealTimers(); }
  });

  it("flushes before a socket close and cancels pending output on disposal", () => {
    vi.useFakeTimers();
    try {
      const term = fakeTerm();
      const socket = fakeSocket();
      const statuses: Status[] = [];
      const link = bridge(term, socket, (s) => statuses.push(s));
      socket.onmessage?.(new MessageEvent("message", { data: new Uint8Array([65]).buffer }));
      socket.onclose?.(new CloseEvent("close", { code: 1000 }));
      expect(term.written.map(text)).toEqual(["A"]);
      expect(statuses.at(-1)?.kind).toBe("ended");
      socket.onmessage?.(new MessageEvent("message", { data: new Uint8Array([66]).buffer }));
      link.dispose();
      vi.runAllTimers();
      expect(term.written.map(text)).toEqual(["A"]);
    } finally { vi.useRealTimers(); }
  });

  it("says why it ended", () => {
    const term = fakeTerm();
    const socket = fakeSocket();
    const statuses: Status[] = [];
    bridge(term, socket, (s) => statuses.push(s));
    socket.onclose?.(new CloseEvent("close", { code: 1006 }));
    expect(statuses.at(-1)).toMatchObject({ kind: "ended", retry: true });
    expect((statuses.at(-1) as { reason: string }).reason).toMatch(/Could not open/);
    expect(endReason({ code: 1000, wasClean: true }, true).reason).toBe("The session ended.");
    expect(endReason({ code: 1006, wasClean: false }, true).reason).toBe("The connection was lost.");
  });

  it("sends the key bar's keys as the terminal would", () => {
    const keys = Object.fromEntries(KEY_BAR.map((k) => [k.name, k.keys]));
    expect(keys["Control C"]).toBe("\x03");
    expect(keys["Up arrow"]).toBe("\x1b[A");
    const socket = fakeSocket();
    socket.readyState = 1;
    const link = bridge(fakeTerm(), socket, () => {});
    link.sendKeys(keys.Escape);
    expect(Array.from(socket.sent[0] as Uint8Array)).toEqual([0x1b]);
  });
});

describe("styles under a strict CSP", () => {
  it("mirrors each style element into a sheet and keeps it current", async () => {
    const root = document.createElement("div");
    document.body.appendChild(root);
    const doc = { adoptedStyleSheets: [] as { text: string; replaceSync(t: string): void }[] };
    const makeSheet = () => ({ text: "", replaceSync(t: string) { this.text = t; } });
    const undo = mirrorInlineStyles(root, doc, makeSheet);
    const style = document.createElement("style");
    style.textContent = ".xterm-rows { color: red }";
    root.appendChild(style);
    await vi.waitFor(() => expect(doc.adoptedStyleSheets.map((s) => s.text)).toEqual([".xterm-rows { color: red }"]));
    style.textContent = ".xterm-rows { color: blue }";
    await vi.waitFor(() => expect(doc.adoptedStyleSheets[0].text).toBe(".xterm-rows { color: blue }"));
    style.remove();
    await vi.waitFor(() => expect(doc.adoptedStyleSheets).toEqual([]));
    root.appendChild(style);
    await vi.waitFor(() => expect(doc.adoptedStyleSheets).toHaveLength(1));
    undo();
    expect(doc.adoptedStyleSheets).toEqual([]);
  });
});
