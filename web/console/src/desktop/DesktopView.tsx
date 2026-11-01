import { RotateCw } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { STROKE } from "../components/Glyphs";
import { type Draw, RfbView, updateRequest } from "./rfb";

/** The live view's address: the thread's desktop relay on this origin. */
export function desktopUrl(location: { protocol: string; host: string }, thread: string): string {
  const scheme = location.protocol === "https:" ? "wss" : "ws";
  return `${scheme}://${location.host}/api/v1/threads/${encodeURIComponent(thread)}/desktop`;
}

type ViewState =
  | { kind: "connecting" }
  | { kind: "live"; width: number; height: number; name: string }
  | { kind: "closed"; reason: string };

/** A live, view-only picture of the thread's machine desktop
 * (docs/plans/in-machine-desktop.md, phase 3). */
export function DesktopView({ thread }: { thread: string }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [state, setState] = useState<ViewState>({ kind: "connecting" });
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    setState({ kind: "connecting" });
    const socket = new WebSocket(desktopUrl(window.location, thread));
    socket.binaryType = "arraybuffer";
    const rfb = new RfbView();
    let closedWith: string | null = null;
    const paint = (draws: Draw[]) => {
      const c = canvas.current;
      const ctx = c?.getContext("2d");
      if (!c || !ctx) return;
      for (const d of draws) {
        if (d.kind === "size") {
          c.width = d.width;
          c.height = d.height;
          setState({ kind: "live", width: d.width, height: d.height, name: d.name });
        } else if (d.kind === "pixels") {
          ctx.putImageData(new ImageData(d.rgba, d.width, d.height), d.x, d.y);
        } else {
          ctx.drawImage(c, d.fromX, d.fromY, d.width, d.height, d.x, d.y, d.width, d.height);
        }
      }
    };
    socket.onmessage = (event) => {
      try {
        const { send, draw } = rfb.feed(new Uint8Array(event.data as ArrayBuffer));
        for (const message of send) socket.send(message);
        paint(draw);
        if (rfb.takePending()) {
          setTimeout(() => {
            if (socket.readyState === WebSocket.OPEN) socket.send(updateRequest(true, rfb.width, rfb.height));
          }, 250);
        }
      } catch (error) {
        closedWith = error instanceof Error ? error.message : "The view stopped.";
        socket.close();
      }
    };
    socket.onclose = (event) => {
      setState({ kind: "closed", reason: closedWith ?? (event.reason || "The view closed.") });
    };
    return () => socket.close();
  }, [thread, attempt]);

  return (
    <section className="desktop-view" aria-label="Desktop">
      <div className="desktop-view-head">
        <p className="small dim" role="status">
          {state.kind === "connecting" && "Connecting to the machine's desktop…"}
          {state.kind === "live" && `Live · view only · ${state.width}×${state.height}`}
          {state.kind === "closed" && state.reason}
        </p>
        {state.kind === "closed" && (
          <button type="button" className="quiet small" onClick={() => setAttempt((n) => n + 1)}>
            <RotateCw size={13} strokeWidth={STROKE} aria-hidden="true" />
            Reconnect
          </button>
        )}
      </div>
      <canvas ref={canvas} className="desktop-canvas" aria-label="The machine's desktop, view only" hidden={state.kind !== "live"} />
      {state.kind === "closed" && state.reason.startsWith("no desktop") && (
        <p className="small dim">The agent starts the desktop with <code>desktop_act</code> when it needs one.</p>
      )}
    </section>
  );
}
