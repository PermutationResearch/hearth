import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { useMe } from "../src/queries";

const account = {
  user: { id: "u1", email: null, display_name: null, instance_admin: false, issuer: "https://idp.test" },
  teams: [{ slug: "acme", name: "Acme", role: "member" }],
  login: null,
};
afterEach(() => vi.unstubAllGlobals());

function queryAccount(body: unknown) {
  vi.stubGlobal("fetch", async () => new Response(JSON.stringify(body), { status: 200 }));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  const view = renderHook(() => useMe(), { wrapper });
  return { ...view, client };
}

it("rejects an account with an invalid administrator flag", async () => {
  const view = queryAccount({ ...account, user: { ...account.user, instance_admin: "yes" } });
  try {
    await waitFor(() => expect(view.result.current.isError).toBe(true));
    expect(view.result.current.error?.message).toMatch(/invalid account response/i);
  } finally { view.unmount(); view.client.clear(); }
});

it("accepts nullable account fields and additional server fields", async () => {
  const view = queryAccount({ ...account, extra: "ignored" });
  try {
    await waitFor(() => expect(view.result.current.isSuccess).toBe(true));
    expect(view.result.current.data?.user.email).toBeNull();
    expect(view.result.current.data?.login).toBeNull();
  } finally { view.unmount(); view.client.clear(); }
});
