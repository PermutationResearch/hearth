import { useEffect, useReducer } from "react";
import { createDeltaBuffer } from "./live-stream";
import { type Live, addDelta, addEvent, emptyLive, setStreaming } from "./threads";
import type { ThreadEvent } from "./types";

type State = { id: string; live: Live; connected: boolean; error: string | null };
type Change =
  | { type: "reset"; id: string }
  | { type: "open" }
  | { type: "lost"; reason: string }
  | { type: "event"; event: ThreadEvent }
  | { type: "delta"; text: string }
  | { type: "partial"; text: string };

function reduce(state: State, change: Change): State {
  switch (change.type) {
    case "reset":
      return { id: change.id, live: emptyLive, connected: false, error: null };
    case "open":
      return { ...state, connected: true, error: null };
    case "lost":
      return { ...state, connected: false, error: change.reason };
    case "event":
      return { ...state, live: addEvent(state.live, change.event) };
    case "delta":
      return { ...state, live: addDelta(state.live, change.text) };
    case "partial":
      return { ...state, live: setStreaming(state.live, change.text) };
  }
}

/** A thread's journal, live. Native SSE retries retain Last-Event-ID. Browser
 * offline closes even an idle socket and online resumes after its last stored
 * sequence. Neither transition discards received history or implies freshness. */
export function useThreadEvents(id: string): State {
  const [state, dispatch] = useReducer(reduce, { id, live: emptyLive, connected: false, error: null });
  useEffect(() => {
    dispatch({ type: "reset", id });
    let source: EventSource | null = null;
    let cursor = 0;
    let offline = navigator.onLine === false;
    let failed = false;
    let disposed = false;
    const lost = (reason: string) => dispatch({ type: "lost", reason });
    // One render per frame, not per token: a fast model must not turn the
    // thread into a render storm. Stored events drain it first, so the
    // journal, not the stream, still decides what the reply said.
    const deltas = createDeltaBuffer(
      (flush) => {
        if (typeof requestAnimationFrame === "function") requestAnimationFrame(flush);
        else setTimeout(flush, 16);
      },
      (text) => dispatch({ type: "delta", text }),
    );

    function connect() {
      if (source || offline || failed || disposed) return;
      const path = `/api/v1/threads/${encodeURIComponent(id)}/events`;
      const stream = new EventSource(cursor ? `${path}?after=${cursor}` : path);
      source = stream;
      const current = () => !disposed && !offline && !failed && source === stream;
      const invalid = (reason: string) => {
        failed = true;
        stream.close();
        source = null;
        lost(reason);
      };
      stream.addEventListener("open", () => { if (current()) dispatch({ type: "open" }); });
      stream.addEventListener("error", () => {
        if (current()) lost("History connection lost; reconnecting. Search includes received entries only.");
      });
      stream.addEventListener("event", (m) => {
        if (!current()) return;
        try {
          const event = JSON.parse((m as MessageEvent<string>).data) as ThreadEvent;
          if (!Number.isSafeInteger(event.seq) || typeof event.kind !== "string" || !event.payload || typeof event.payload !== "object") {
            throw new Error("invalid journal event");
          }
          deltas.flush();
          cursor = Math.max(cursor, event.seq);
          dispatch({ type: "event", event });
        } catch {
          invalid("Could not read the thread history. Reload this thread to retry; search results are incomplete.");
        }
      });
      // `partial` is the reply so far, sent once on (re)connecting mid-reply;
      // it replaces anything the previous connection streamed, so buffered
      // deltas from that connection are dropped rather than replayed.
      stream.addEventListener("partial", (m) => {
        if (!current()) return;
        try {
          const { text } = JSON.parse((m as MessageEvent<string>).data) as { text: string };
          if (typeof text !== "string") throw new Error("invalid streamed text");
          deltas.drop();
          dispatch({ type: "partial", text });
        } catch {
          invalid("Could not read the live reply. Reload this thread to retry.");
        }
      });
      stream.addEventListener("delta", (m) => {
        if (!current()) return;
        try {
          const { text } = JSON.parse((m as MessageEvent<string>).data) as { text: string };
          if (typeof text !== "string") throw new Error("invalid streamed text");
          deltas.push(text);
        } catch {
          invalid("Could not read the live reply. Reload this thread to retry.");
        }
      });
      // The server fell too far behind the live broadcast: it sends the last
      // sequence it delivered and expects a fresh connection from there.
      // Without this the view silently stops at the lag point.
      stream.addEventListener("resync", (m) => {
        if (!current()) return;
        const last = Number((m as MessageEvent<string>).data);
        if (Number.isSafeInteger(last)) cursor = Math.max(cursor, last);
        deltas.drop();
        stream.close();
        source = null;
        connect();
      });
    }
    function disconnected() {
      offline = true;
      if (failed) return;
      source?.close();
      source = null;
      lost("Browser is offline; history may be stale. Reconnecting when online.");
    }
    function online() {
      offline = false;
      connect();
    }
    window.addEventListener("offline", disconnected);
    window.addEventListener("online", online);
    if (offline) disconnected(); else connect();
    return () => {
      disposed = true;
      deltas.dispose();
      window.removeEventListener("offline", disconnected);
      window.removeEventListener("online", online);
      source?.close();
    };
  }, [id]);
  // Do not expose the previous identity during the render before effects.
  return state.id === id ? state : { id, live: emptyLive, connected: false, error: null };
}
