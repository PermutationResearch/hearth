import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { BUNDLED_PROFILES } from "../src/harness/profile";
import { useProfileAuthoring } from "../src/harness/useProfileAuthoring";
import type { ThreadEvent } from "../src/types";

afterEach(cleanup);
const event = (seq: number, kind: string, payload: Record<string, unknown> = {}, person: string | null = null): ThreadEvent => ({ seq, kind, payload, actor_user: person, actor_kind: person ? "user" : "system", at_unix: seq });
function setup(enabled = true) {
  const send = vi.fn(async (_text: string) => {});
  const view = renderHook(({ events, thread, allowed }) => useProfileAuthoring({ thread, person: "alice", events, enabled: allowed, send }), {
    initialProps: { events: [] as ThreadEvent[], thread: "thread-1", allowed: enabled },
  });
  function recorded(end = "turn.completed", requestId?: string) {
    const text = send.mock.calls.at(-1)![0];
    const id = requestId ?? /Hearth interface design request ([^.]+)\./.exec(text)![1];
    return [event(1, "user.message", { text }, "alice"), event(2, "turn.started"), event(3, "assistant.message", { text: JSON.stringify({ requestId: id, profile: BUNDLED_PROFILES[2] }) }), event(4, end)];
  }
  return { view, send, recorded };
}

it("uses a visible normal thread request and waits for its correlated recorded completion", async () => {
  const { view, send, recorded } = setup();
  let result: unknown;
  let promise: Promise<unknown>;
  await act(async () => { promise = view.result.current!("Reports on the right", BUNDLED_PROFILES[0]); void promise.then(value => { result = value; }); });
  expect(send.mock.calls[0][0]).toContain("visible, metered request in this thread");
  expect(send.mock.calls[0][0]).toContain("Reports on the right");
  const events = recorded();
  view.rerender({ events: events.slice(0, 3), thread: "thread-1", allowed: false });
  expect(result).toBeUndefined();
  view.rerender({ events, thread: "thread-1", allowed: true });
  await expect(promise!).resolves.toEqual(BUNDLED_PROFILES[2]);
});

it("rejects failure and cancellation instead of accepting a plausible assistant profile", async () => {
  for (const ending of ["turn.failed", "turn.cancelled", "turn.stopped"]) {
    const { view, recorded } = setup();
    let outcome: Promise<unknown>;
    await act(async () => { outcome = view.result.current!("Compact", BUNDLED_PROFILES[0]).catch(error => error.message); });
    view.rerender({ events: recorded(ending), thread: "thread-1", allowed: true });
    expect(await outcome!).toContain("did not complete");
    view.unmount();
  }
});

it("does not accept an old or mismatched reply and abandons waiting when the thread closes", async () => {
  const { view, recorded } = setup();
  let outcome: Promise<unknown>;
  await act(async () => { outcome = view.result.current!("Compact", BUNDLED_PROFILES[0]).catch(error => error.message); });
  view.rerender({ events: recorded("turn.completed", "old-request"), thread: "thread-1", allowed: true });
  expect(await outcome!).toContain("does not match");
  await act(async () => { outcome = view.result.current!("Try again", BUNDLED_PROFILES[0]).catch(error => error.message); });
  view.unmount();
  expect(await outcome!).toContain("conversation closed");
});

it("does not advertise authoring for a thread the current person cannot steer", () => {
  const { view, send } = setup(false);
  expect(view.result.current).toBeUndefined();
  expect(send).not.toHaveBeenCalled();
});

it("requires a recorded turn start and a matching request ID before returning a preview", async () => {
  const { view, recorded } = setup();
  let outcome: Promise<unknown>;
  await act(async () => { outcome = view.result.current!("Compact", BUNDLED_PROFILES[0]).catch(error => error.message); });
  view.rerender({ events: recorded().filter(item => item.kind !== "turn.started"), thread: "thread-1", allowed: true });
  expect(await outcome!).toContain("recorded layout response");
});

it("abandons the preview waiter on abort and can accept another deliberate request", async () => {
  const { view, send } = setup();
  const controller = new AbortController();
  let outcome: Promise<unknown>;
  await act(async () => { outcome = view.result.current!("Compact", BUNDLED_PROFILES[0], controller.signal).catch(error => error.message); });
  act(() => controller.abort());
  expect(await outcome!).toContain("Preview waiting stopped");
  await act(async () => { outcome = view.result.current!("Again", BUNDLED_PROFILES[0]).catch(error => error.message); });
  expect(send).toHaveBeenCalledTimes(2);
  view.unmount();
  expect(await outcome!).toContain("conversation closed");
});
