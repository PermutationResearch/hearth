/** A view-only VNC (RFB 3.8) client: feed it the server's bytes, send what
 * it returns, and draw what it reports. It asks for 32-bit pixels in Raw
 * and CopyRect encodings (and desktop resizes), and never sends keys or
 * pointer events; the control plane drops them anyway. Pure: no I/O. */

export type Draw =
  | { kind: "size"; width: number; height: number; name: string }
  /** Pixels as RGBA, ready for `ImageData`. */
  | { kind: "pixels"; x: number; y: number; width: number; height: number; rgba: Uint8ClampedArray<ArrayBuffer> }
  | { kind: "copy"; x: number; y: number; width: number; height: number; fromX: number; fromY: number };

/** A message to send: bytes over a plain `ArrayBuffer`, as `WebSocket.send` takes. */
export type Bytes = Uint8Array<ArrayBuffer>;

const RAW = 0;
const COPY_RECT = 1;
const DESKTOP_SIZE = -223;

type Stage = "version" | "security" | "result" | "init" | "messages";

export class RfbView {
  private stage: Stage = "version";
  private buf = new Uint8Array(0);
  width = 0;
  height = 0;
  /** Rectangles left in the update being read. */
  private rects = 0;
  /** An empty update arrived: the next request is due. */
  private pending = false;

  /** The server's bytes in; what to send back and what to draw out. */
  feed(bytes: Uint8Array): { send: Bytes[]; draw: Draw[] } {
    const merged = new Uint8Array(this.buf.length + bytes.length);
    merged.set(this.buf);
    merged.set(bytes, this.buf.length);
    this.buf = merged;
    const send: Bytes[] = [];
    const draw: Draw[] = [];
    for (;;) {
      const used = this.step(send, draw);
      if (used === 0) break;
      this.buf = this.buf.subarray(used);
    }
    return { send, draw };
  }

  /** Reads one unit at the head of the buffer; returns the bytes it used, 0 when it needs more. */
  private step(send: Bytes[], draw: Draw[]): number {
    const b = this.buf;
    const view = new DataView(b.buffer, b.byteOffset, b.byteLength);
    switch (this.stage) {
      case "version": {
        if (b.length < 12) return 0;
        const text = new TextDecoder().decode(b.subarray(0, 12));
        if (!text.startsWith("RFB 003.")) throw new Error("This is not a VNC desktop.");
        send.push(new TextEncoder().encode("RFB 003.008\n"));
        this.stage = "security";
        return 12;
      }
      case "security": {
        if (b.length < 1) return 0;
        const count = b[0];
        if (count === 0) throw new Error("The desktop refused the connection.");
        if (b.length < 1 + count) return 0;
        if (!Array.from(b.subarray(1, 1 + count)).includes(1)) throw new Error("The desktop wants a password, which a view does not have.");
        send.push(Uint8Array.of(1));
        this.stage = "result";
        return 1 + count;
      }
      case "result": {
        if (b.length < 4) return 0;
        if (view.getUint32(0) !== 0) throw new Error("The desktop refused the connection.");
        send.push(Uint8Array.of(1)); // ClientInit: shared
        this.stage = "init";
        return 4;
      }
      case "init": {
        if (b.length < 24) return 0;
        const nameLength = view.getUint32(20);
        if (b.length < 24 + nameLength) return 0;
        this.width = view.getUint16(0);
        this.height = view.getUint16(2);
        const name = new TextDecoder().decode(b.subarray(24, 24 + nameLength));
        draw.push({ kind: "size", width: this.width, height: this.height, name });
        send.push(pixelFormat(), encodings(), updateRequest(false, this.width, this.height));
        this.stage = "messages";
        return 24 + nameLength;
      }
      case "messages":
        return this.rects > 0 ? this.rect(view, draw, send) : this.message(view);
    }
  }

  private message(view: DataView): number {
    const b = this.buf;
    if (b.length < 1) return 0;
    switch (b[0]) {
      case 0: // FramebufferUpdate
        if (b.length < 4) return 0;
        this.rects = view.getUint16(2);
        if (this.rects === 0) this.pending = true;
        return 4;
      case 1: { // SetColourMapEntries (not used with true colour)
        if (b.length < 6) return 0;
        const n = view.getUint16(4);
        return b.length < 6 + n * 6 ? 0 : 6 + n * 6;
      }
      case 2: // Bell
        return 1;
      case 3: { // ServerCutText: ignored in a view
        if (b.length < 8) return 0;
        const n = view.getUint32(4);
        return b.length < 8 + n ? 0 : 8 + n;
      }
      default:
        throw new Error(`The desktop sent message ${b[0]}, which a view does not read.`);
    }
  }

  private rect(view: DataView, draw: Draw[], send: Bytes[]): number {
    const b = this.buf;
    if (b.length < 12) return 0;
    const x = view.getUint16(0), y = view.getUint16(2), width = view.getUint16(4), height = view.getUint16(6);
    const encoding = view.getInt32(8);
    let used: number;
    if (encoding === RAW) {
      const size = width * height * 4;
      if (b.length < 12 + size) return 0;
      const rgba = new Uint8ClampedArray(size);
      const px = b.subarray(12, 12 + size);
      for (let i = 0; i < size; i += 4) {
        // Little-endian 32-bit pixels with red at shift 16: bytes B, G, R, X.
        rgba[i] = px[i + 2];
        rgba[i + 1] = px[i + 1];
        rgba[i + 2] = px[i];
        rgba[i + 3] = 255;
      }
      draw.push({ kind: "pixels", x, y, width, height, rgba });
      used = 12 + size;
    } else if (encoding === COPY_RECT) {
      if (b.length < 16) return 0;
      draw.push({ kind: "copy", x, y, width, height, fromX: view.getUint16(12), fromY: view.getUint16(14) });
      used = 16;
    } else if (encoding === DESKTOP_SIZE) {
      this.width = width;
      this.height = height;
      draw.push({ kind: "size", width, height, name: "" });
      used = 12;
    } else {
      throw new Error(`The desktop used encoding ${encoding}, which a view did not ask for.`);
    }
    this.rects -= 1;
    if (this.rects === 0) send.push(updateRequest(true, this.width, this.height));
    return used;
  }

  /** Whether an empty update arrived and the next request is due (then clears it). */
  takePending(): boolean {
    const due = this.pending;
    this.pending = false;
    return due;
  }
}

function pixelFormat(): Bytes {
  const m = new Uint8Array(20);
  const v = new DataView(m.buffer);
  m[0] = 0; // SetPixelFormat
  m[4] = 32; // bits per pixel
  m[5] = 24; // depth
  m[6] = 0; // little-endian
  m[7] = 1; // true colour
  v.setUint16(8, 255);
  v.setUint16(10, 255);
  v.setUint16(12, 255);
  m[14] = 16; // red shift
  m[15] = 8; // green shift
  m[16] = 0; // blue shift
  return m;
}

function encodings(): Bytes {
  const list = [COPY_RECT, RAW, DESKTOP_SIZE];
  const m = new Uint8Array(4 + 4 * list.length);
  const v = new DataView(m.buffer);
  m[0] = 2; // SetEncodings
  v.setUint16(2, list.length);
  list.forEach((e, i) => v.setInt32(4 + 4 * i, e));
  return m;
}

export function updateRequest(incremental: boolean, width: number, height: number): Bytes {
  const m = new Uint8Array(10);
  const v = new DataView(m.buffer);
  m[0] = 3; // FramebufferUpdateRequest
  m[1] = incremental ? 1 : 0;
  v.setUint16(6, width);
  v.setUint16(8, height);
  return m;
}
