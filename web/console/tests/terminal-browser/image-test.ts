import "@xterm/xterm/css/xterm.css";
import { Terminal } from "@xterm/xterm";
import { bridge, type SocketLike } from "../../src/terminal";
import { loadTerminalImages } from "../../src/terminal-images";

Object.assign(window, { runImageTest: async () => {
  const term = new Terminal({ cols: 80, rows: 24, scrollback: 5000 });
  const image = loadTerminalImages(term);
  term.open(document.querySelector("#terminal")!);
  const socket: SocketLike = { readyState: 1, binaryType: "", send() {}, close() {}, onopen: null, onmessage: null, onclose: null, onerror: null };
  const link = bridge(term, socket, () => {});
  if (!socket.onmessage || !socket.onclose) throw new Error("Terminal bridge did not attach socket handlers");
  const bytes = new TextEncoder().encode('\x1bPq"1;1;20;6#0;2;100;0;0#0!20~\x1b\\');
  for (let i = 0; i < bytes.length; i += 3) {
    const part = bytes.slice(i, i + 3);
    socket.onmessage(new MessageEvent("message", { data: part.buffer }));
  }
  socket.onclose(new CloseEvent("close", { code: 1000, wasClean: true }));
  await new Promise<void>((resolve) => term.write("", resolve));
  await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
  const stored = image.getImageAtBufferCell(0, 0);
  const canvases = [...document.querySelectorAll('canvas')].map((canvas) => {
    const ctx = canvas.getContext('2d');
    if (!ctx || !canvas.width || !canvas.height) return { width: canvas.width, height: canvas.height, red: 0 };
    const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
    let red = 0;
    for (let i = 0; i < data.length; i += 4) if (data[i] > 200 && data[i + 1] < 30 && data[i + 2] < 30 && data[i + 3] > 0) red++;
    return { width: canvas.width, height: canvas.height, red };
  });
  const result = { stored: !!stored, width: stored?.width, height: stored?.height, canvases };
  link.dispose(); term.dispose();
  return result;
} });
