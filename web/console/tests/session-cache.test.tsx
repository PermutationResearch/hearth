import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, renderHook } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { keys, useSignOut } from "../src/queries";

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function session(logoutStatus = 204) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } });
  vi.stubGlobal("fetch", async (url: string) => {
    if (url === "/api/v1/csrf") return new Response(JSON.stringify({ csrf: "session-token" }));
    if (url === "/auth/web/logout") return new Response(logoutStatus === 204 ? null : JSON.stringify({ error: "Logout failed" }), { status: logoutStatus });
    throw new Error(`Unexpected request: ${url}`);
  });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  return { client, view: renderHook(() => useSignOut(), { wrapper }) };
}

it("requires a fresh authorized read after successful logout instead of reusing private cache", async () => {
  const { client, view } = session();
  const key = keys.thread("private-thread");
  await client.fetchQuery({ queryKey: key, queryFn: async () => "previous person's private thread" });
  await act(async () => { await view.result.current.mutateAsync(); });
  let authorizedReads = 0;
  const reopened = await client.fetchQuery({ queryKey: key, queryFn: async () => { authorizedReads++; return "access denied"; } });
  expect(reopened).toBe("access denied");
  expect(authorizedReads).toBe(1);
  client.clear();
});

it("prevents a private read already in flight from repopulating the signed-out cache", async () => {
  const { client, view } = session();
  const key = keys.thread("slow-private-thread");
  let finish!: (value: string) => void;
  const read = new Promise<string>(resolve => { finish = resolve; });
  const query = client.fetchQuery({ queryKey: key, queryFn: () => read }).catch(() => undefined);
  await act(async () => { await view.result.current.mutateAsync(); });
  finish("late private history");
  await read;
  await query;
  expect(client.getQueryData(key)).toBeUndefined();
  client.clear();
});

it("retains authenticated data when logout fails so the user can retry", async () => {
  const { client, view } = session(503);
  const key = keys.thread("private-thread");
  await client.fetchQuery({ queryKey: key, queryFn: async () => "still signed in" });
  await act(async () => { await expect(view.result.current.mutateAsync()).rejects.toThrow("Logout failed"); });
  expect(client.getQueryData(key)).toBe("still signed in");
  client.clear();
});
