// The browser terminal's plumbing, kept apart from the page so it can be
// tested without a real terminal emulator or socket.
//
// The control plane relays one login shell per WebSocket
// (`/api/v1/teams/{team}/machines/{machine}/terminal`): binary frames carry
// the terminal's bytes both ways, and a text frame
// `{"type":"resize","cols":..,"rows":..}` resizes it.

export type Status =
  | { kind: "connecting" }
  | { kind: "open" }
  | { kind: "ended"; reason: string; retry: boolean };

/** The parts of an xterm.js `Terminal` the bridge uses. */
export interface TermLike {
  write(data: Uint8Array | string): void;
  onData(listener: (data: string) => void): { dispose(): void };
  onBinary(listener: (data: string) => void): { dispose(): void };
}

/** The parts of a `WebSocket` the bridge uses. */
export interface SocketLike {
  binaryType: string;
  readyState: number;
  send(data: string | Uint8Array<ArrayBuffer>): void;
  close(code?: number, reason?: string): void;
  onopen: ((ev: Event) => void) | null;
  onmessage: ((ev: MessageEvent) => void) | null;
  onclose: ((ev: CloseEvent) => void) | null;
  onerror: ((ev: Event) => void) | null;
}

const OPEN = 1;

export function clampSize(cols: number, rows: number): { cols: number; rows: number } {
  const whole = (n: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, Math.floor(n) || lo));
  return { cols: whole(cols, 10, 500), rows: whole(rows, 2, 300) };
}

/** The terminal's WebSocket URL on this page's origin. */
export function terminalUrl(
  location: { protocol: string; host: string },
  team: string,
  machine: string,
  cols: number,
  rows: number,
): string {
  const scheme = location.protocol === "https:" ? "wss" : "ws";
  const size = clampSize(cols, rows);
  return `${scheme}://${location.host}/api/v1/teams/${encodeURIComponent(team)}/machines/${encodeURIComponent(
    machine,
  )}/terminal?cols=${size.cols}&rows=${size.rows}`;
}

/** What a closed socket means, for the person looking at it. */
export function endReason(ev: { code: number; wasClean: boolean }, opened: boolean): { reason: string; retry: boolean } {
  if (!opened) {
    return {
      reason: "Could not open a terminal. You may not have SSH access to this machine, or it could not be reached.",
      retry: true,
    };
  }
  if (ev.code === 1000 || ev.code === 1005) return { reason: "The session ended.", retry: true };
  return { reason: "The connection was lost.", retry: true };
}

const encoder = new TextEncoder();

// Keep the bridge's pending batch small and give interactive output a short
// path to the parser. This does not bound xterm's own asynchronous write queue.
const OUTPUT_BATCH_BYTES = 64 * 1024;
const OUTPUT_BATCH_FRAMES = 128;
const OUTPUT_BATCH_DELAY_MS = 4;

/** Connect a terminal to a socket. Returns controls; `dispose` closes both
 * directions and the socket. */
export function bridge(term: TermLike, socket: SocketLike, onStatus: (s: Status) => void) {
  let opened = false;
  let last = "";
  let pending: Uint8Array[] = [];
  let pendingBytes = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const flush = () => {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
    if (!pending.length) return;
    const chunks = pending;
    const size = pendingBytes;
    pending = [];
    pendingBytes = 0;
    if (chunks.length === 1) {
      term.write(chunks[0]);
      return;
    }
    const joined = new Uint8Array(size);
    let offset = 0;
    for (const chunk of chunks) {
      joined.set(chunk, offset);
      offset += chunk.length;
    }
    term.write(joined);
  };
  const enqueue = (data: Uint8Array) => {
    if (!data.length) return;
    if (pendingBytes + data.length > OUTPUT_BATCH_BYTES) flush();
    if (data.length >= OUTPUT_BATCH_BYTES) {
      term.write(data);
      return;
    }
    pending.push(data);
    pendingBytes += data.length;
    if (pendingBytes >= OUTPUT_BATCH_BYTES || pending.length >= OUTPUT_BATCH_FRAMES) flush();
    else if (timer === undefined) timer = setTimeout(flush, OUTPUT_BATCH_DELAY_MS);
  };
  socket.binaryType = "arraybuffer";
  onStatus({ kind: "connecting" });
  socket.onopen = () => {
    opened = true;
    onStatus({ kind: "open" });
  };
  socket.onmessage = (ev) => {
    // Binary frames only; checked by tag so a buffer from another realm counts.
    if (Object.prototype.toString.call(ev.data) === "[object ArrayBuffer]") {
      enqueue(new Uint8Array(ev.data as ArrayBuffer));
    }
  };
  socket.onclose = (ev) => {
    flush();
    const end = endReason(ev, opened);
    onStatus({ kind: "ended", ...end });
  };
  socket.onerror = () => {};
  const send = (text: string) => {
    if (socket.readyState === OPEN) socket.send(encoder.encode(text));
  };
  const typed = term.onData(send);
  // Mouse reports and similar arrive as binary strings: one char per byte.
  const binary = term.onBinary((data) => {
    if (socket.readyState !== OPEN) return;
    const bytes = new Uint8Array(data.length);
    for (let i = 0; i < data.length; i++) bytes[i] = data.charCodeAt(i) & 0xff;
    socket.send(bytes);
  });
  return {
    resize(cols: number, rows: number) {
      const size = clampSize(cols, rows);
      const message = JSON.stringify({ type: "resize", ...size });
      if (message === last || socket.readyState !== OPEN) return;
      last = message;
      socket.send(message);
    },
    /** Keys from the on-screen key bar. */
    sendKeys: send,
    dispose() {
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
      pending = [];
      pendingBytes = 0;
      typed.dispose();
      binary.dispose();
      socket.onopen = socket.onmessage = socket.onclose = socket.onerror = null;
      socket.close(1000, "closed");
    },
  };
}

/** Keys a phone keyboard lacks, as the terminal expects them. */
export const KEY_BAR: { label: string; name: string; keys: string }[] = [
  { label: "Esc", name: "Escape", keys: "\x1b" },
  { label: "Tab", name: "Tab", keys: "\t" },
  { label: "Ctrl-C", name: "Control C", keys: "\x03" },
  { label: "Ctrl-D", name: "Control D", keys: "\x04" },
  { label: "↑", name: "Up arrow", keys: "\x1b[A" },
  { label: "↓", name: "Down arrow", keys: "\x1b[B" },
  { label: "←", name: "Left arrow", keys: "\x1b[D" },
  { label: "→", name: "Right arrow", keys: "\x1b[C" },
];

interface SheetLike {
  replaceSync(text: string): void;
}

interface AdoptingDocument {
  adoptedStyleSheets: SheetLike[];
}

/** xterm.js styles itself with `<style>` elements, which this console's
 * Content-Security-Policy (`style-src 'self'`, no inline styles) does not
 * apply. Copy each one under `root` into a constructable stylesheet, which
 * script may set, and keep it current. Returns the undo. */
export function mirrorInlineStyles(
  root: HTMLElement,
  doc: AdoptingDocument = document as unknown as AdoptingDocument,
  makeSheet: () => SheetLike = () => new CSSStyleSheet(),
): () => void {
  if (!("adoptedStyleSheets" in doc)) return () => {};
  const sheets = new Map<HTMLStyleElement, SheetLike>();
  const sync = () => {
    for (const el of Array.from(root.querySelectorAll("style"))) {
      let sheet = sheets.get(el);
      if (!sheet) {
        sheet = makeSheet();
        sheets.set(el, sheet);
        doc.adoptedStyleSheets = [...doc.adoptedStyleSheets, sheet];
      }
      sheet.replaceSync(el.textContent ?? "");
    }
    for (const [el, sheet] of Array.from(sheets)) {
      if (!root.contains(el)) {
        sheets.delete(el);
        doc.adoptedStyleSheets = doc.adoptedStyleSheets.filter((s) => s !== sheet);
      }
    }
  };
  const observer = new MutationObserver(sync);
  observer.observe(root, { childList: true, subtree: true, characterData: true });
  sync();
  return () => {
    observer.disconnect();
    const mine = new Set(sheets.values());
    doc.adoptedStyleSheets = doc.adoptedStyleSheets.filter((s) => !mine.has(s));
    sheets.clear();
  };
}
