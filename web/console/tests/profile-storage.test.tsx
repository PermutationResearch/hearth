import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { BUNDLED_PROFILES } from "../src/harness/profile";
import { useUiProfile } from "../src/harness/useUiProfile";

beforeEach(() => localStorage.clear());
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it("loads and selects an immutable server revision, then saves a new revision before selecting it", async () => {
  const profile = { ...BUNDLED_PROFILES[3], id: "my-desk", name: "My desk" };
  const calls: { path: string; body: unknown }[] = [];
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    calls.push({ path, body });
    if (path === "/api/v1/csrf") return Response.json({ csrf: "test-csrf" });
    if (init.method === "POST") return Response.json({ revision: "revision-2", profile: body });
    if (init.method === "PUT") return Response.json(body);
    return Response.json(path === "/api/v1/ui-profiles" ? { profiles: [{ revision: "revision-1", profile }] } : { profile_id: "my-desk", revision: "revision-1" });
  });
  const view = renderHook(() => useUiProfile("person-1"));
  await waitFor(() => expect(view.result.current.profile.id).toBe("my-desk"));
  expect(view.result.current.storage).toBe("server");
  await act(async () => view.result.current.apply({ ...profile, name: "Changed desk" }));
  expect(calls.filter(call => call.body)).toEqual([
    { path: "/api/v1/ui-profiles", body: { ...profile, name: "Changed desk" } },
    { path: "/api/v1/me/ui-preferences", body: { profile_id: "my-desk", revision: "revision-2" } },
  ]);
});

it("falls back to browser storage only when the profile endpoints are absent", async () => {
  vi.stubGlobal("fetch", async () => Response.json({ error: "not found" }, { status: 404 }));
  const view = renderHook(() => useUiProfile("person-1"));
  await waitFor(() => expect(view.result.current.storage).toBe("local"));
  await act(async () => view.result.current.apply(BUNDLED_PROFILES[2]));
  expect(JSON.parse(localStorage.getItem("hearth.ui-profile.v1.person-1")!).id).toBe("claude-style");
});

it("reports server failure without declaring local fallback or successful persistence", async () => {
  vi.stubGlobal("fetch", async () => Response.json({ error: "profile database unavailable" }, { status: 503 }));
  const view = renderHook(() => useUiProfile("person-1"));
  await waitFor(() => expect(view.result.current.error).toContain("database unavailable"));
  expect(view.result.current.storage).toBe("unavailable");
  await act(async () => view.result.current.apply(BUNDLED_PROFILES[1]));
  expect(view.result.current.error).toContain("was not saved");
  expect(view.result.current.storage).not.toBe("local");
});
