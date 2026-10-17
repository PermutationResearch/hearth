import { useEffect, useReducer } from "react";
import { type Live, addDelta, addEvent, emptyLive } from "./threads";
import type { ThreadEvent } from "./types";

type State = { live: Live; connected: boolean };
type Change =
  | { type: "open" }
  | { type: "lost" }
  | { type: "event"; event: ThreadEvent }
  | { type: "delta"; text: string };

function reduce(state: State, change: Change): State {
  switch (change.type) {
    case "open":
      return { ...state, connected: true };
    case "lost":
      return { ...state, connected: false };
    case "event":
      return { ...state, live: addEvent(state.live, change.event) };
    case "delta":
      return { ...state, live: addDelta(state.live, change.text) };
  }
}

/** A thread's journal, live: the stored events (replayed when the stream
 * opens) and the model's text as it streams. The browser reconnects by
 * itself and resumes after the last event it got (`Last-Event-ID`); a
 * server-side `resync` ends the stream so that it does. */
export function useThreadEvents(id: string): State {
  const [state, dispatch] = useReducer(reduce, { live: emptyLive, connected: false });
  useEffect(() => {
    const source = new EventSource(`/api/v1/threads/${encodeURIComponent(id)}/events`);
    source.addEventListener("open", () => dispatch({ type: "open" }));
    source.addEventListener("error", () => dispatch({ type: "lost" }));
    source.addEventListener("event", (m) => {
      dispatch({ type: "event", event: JSON.parse((m as MessageEvent<string>).data) as ThreadEvent });
    });
    source.addEventListener("delta", (m) => {
      const { text } = JSON.parse((m as MessageEvent<string>).data) as { text: string };
      dispatch({ type: "delta", text });
    });
    return () => source.close();
  }, [id]);
  return state;
}
