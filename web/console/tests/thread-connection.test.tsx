import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useThreadEvents } from "../src/useThreadEvents";

// EventSource is the nondeterministic transport boundary. A browser can
// announce offline without reporting an error on an already-open idle SSE.
class Source {
  static opened: Source[] = [];
  readonly listeners = new Map<string, ((event: MessageEvent<string>) => void)[]>();
  closed = false;
  constructor(readonly url: string) { Source.opened.push(this); }
  addEventListener(kind: string, callback: (event: MessageEvent<string>) => void) {
    this.listeners.set(kind, [...(this.listeners.get(kind) ?? []), callback]);
  }
  close() { this.closed = true; }
  emit(kind: string, value?: unknown) {
    for (const callback of this.listeners.get(kind) ?? []) callback(new MessageEvent(kind, { data: JSON.stringify(value) }));
  }
}

beforeEach(() => {
  Source.opened = [];
  vi.stubGlobal("EventSource", Source);
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it("marks an idle stream offline immediately and resumes durable history after its cursor", () => {
  const view = renderHook(() => useThreadEvents("thread-1"));
  const source = Source.opened[0];
  act(() => {
    source.emit("open");
    source.emit("event", { seq: 42, kind: "todo.updated", payload: { source: "agent_report" }, at_unix: 10, actor_kind: "system", actor_user: null });
  });
  expect(view.result.current.connected).toBe(true);
  act(() => { window.dispatchEvent(new Event("offline")); });
  expect(view.result.current.connected, "offline is stale even if EventSource emits no error").toBe(false);
  expect(source.closed).toBe(true);
  expect(view.result.current.live.events.map(event => event.seq)).toEqual([42]);
  // A late notification from the closed socket cannot claim fresh data.
  act(() => { source.emit("open"); });
  expect(view.result.current.connected).toBe(false);
  act(() => { window.dispatchEvent(new Event("online")); });
  const resumed = Source.opened[1];
  expect(resumed.url).toBe("/api/v1/threads/thread-1/events?after=42");
  expect(view.result.current.connected, "online alone is not a connected journal").toBe(false);
  act(() => {
    resumed.emit("open");
    resumed.emit("event", { seq: 42, kind: "todo.updated", payload: { source: "agent_report" }, at_unix: 10, actor_kind: "system", actor_user: null });
    resumed.emit("event", { seq: 43, kind: "turn.completed", payload: {}, at_unix: 11, actor_kind: "system", actor_user: null });
  });
  expect(view.result.current.connected).toBe(true);
  expect(view.result.current.error).toBeNull();
  expect(view.result.current.live.events.map(event => event.seq)).toEqual([42, 43]);
  view.unmount();
  expect(resumed.closed).toBe(true);
  act(() => { window.dispatchEvent(new Event("online")); });
  expect(Source.opened).toHaveLength(2);
});

it("coalesces a burst of deltas into one frame and reconnects on resync", () => {
  vi.useFakeTimers();
  try {
    const view = renderHook(() => useThreadEvents("thread-1"));
    const source = Source.opened[0];
    act(() => {
      source.emit("open");
      source.emit("delta", { text: "a" });
      source.emit("delta", { text: "b" });
    });
    expect(view.result.current.live.streaming, "no render before the frame").toBe("");
    act(() => { vi.advanceTimersByTime(32); });
    expect(view.result.current.live.streaming).toBe("ab");

    act(() => { source.emit("resync", 7); });
    expect(source.closed).toBe(true);
    const resumed = Source.opened[1];
    expect(resumed.url).toBe("/api/v1/threads/thread-1/events?after=7");
    act(() => {
      resumed.emit("delta", { text: "c" });
      vi.advanceTimersByTime(32);
    });
    expect(view.result.current.live.streaming, "resync keeps text already shown").toBe("abc");
    view.unmount();
  } finally {
    vi.useRealTimers();
  }
});

it("keeps malformed journal failures reload-only across a network transition", () => {
  const view = renderHook(() => useThreadEvents("thread-1"));
  const source = Source.opened[0];
  act(() => { source.emit("open"); source.emit("event", { seq: "invalid" }); });
  expect(view.result.current.error).toContain("Could not read the thread history");
  act(() => { window.dispatchEvent(new Event("offline")); window.dispatchEvent(new Event("online")); });
  expect(Source.opened).toHaveLength(1);
  expect(view.result.current.connected).toBe(false);
  expect(view.result.current.error).toContain("Could not read the thread history");
});


it("resets history, pending approvals and deltas when a cached thread identity changes", () => {
  const view = renderHook(({ id }) => useThreadEvents(id), { initialProps: { id: "thread-1" } });
  const old = Source.opened[0];
  act(() => {
    old.emit("open");
    old.emit("event", { seq: 42, kind: "tool.pending", payload: { call_id: "old-approval", tool: "bash", args: { command: "old command" } }, at_unix: 10 });
    old.emit("delta", { text: "old partial response" });
  });
  expect(view.result.current.live.events).toHaveLength(1);
  view.rerender({ id: "thread-2" });
  expect(old.closed).toBe(true);
  expect(view.result.current.connected).toBe(false);
  expect(view.result.current.live.events).toEqual([]);
  expect(view.result.current.live.streaming).toBe("");
  const next = Source.opened[1];
  act(() => {
    old.emit("event", { seq: 43, kind: "user.message", payload: { text: "late old message" }, at_unix: 11 });
    next.emit("open");
    next.emit("event", { seq: 1, kind: "user.message", payload: { text: "new thread message" }, at_unix: 12 });
  });
  expect(view.result.current.live.events.map(event => event.payload.text)).toEqual(["new thread message"]);
  expect(view.result.current.connected).toBe(true);
});

it("shows the whole reply after reconnecting mid-reply, without a gap or a repeat", () => {
  vi.useFakeTimers();
  try {
  const view = renderHook(() => useThreadEvents("thread-1"));
  const source = Source.opened[0];
  act(() => {
    source.emit("open");
    source.emit("event", { seq: 7, kind: "turn.started", payload: {}, at_unix: 10, actor_kind: "system", actor_user: null });
    source.emit("delta", { text: "Hel" });
    vi.advanceTimersByTime(32);
  });
  expect(view.result.current.live.streaming).toBe("Hel");
  // "lo wor" streams while this client is offline.
  act(() => { window.dispatchEvent(new Event("offline")); window.dispatchEvent(new Event("online")); });
  const resumed = Source.opened[1];
  act(() => {
    resumed.emit("open");
    resumed.emit("partial", { text: "Hello wor" });
    resumed.emit("delta", { text: "ld" });
    vi.advanceTimersByTime(32);
  });
  expect(view.result.current.live.streaming).toBe("Hello world");
  } finally {
    vi.useRealTimers();
  }
});
