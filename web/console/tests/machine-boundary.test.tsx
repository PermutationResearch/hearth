import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { useMachine, useMachines } from "../src/machines/queries";

afterEach(() => vi.unstubAllGlobals());

it("rejects a machine list whose state has the wrong JSON type", async () => {
  vi.stubGlobal("fetch", async () => new Response(JSON.stringify([{ name: "dev", state: 42 }]), { status: 200 }));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  const { result, unmount } = renderHook(() => useMachines("acme"), { wrapper });
  try {
    await waitFor(() => expect(result.current.isError).toBe(true));
    expect(result.current.error?.message).toMatch(/invalid machine list/i);
  } finally { unmount(); client.clear(); }
});

const machine = {
  id: "m1", team_id: "t1", name: "dev", host_id: "h1", host_machine_name: "hm1",
  image: "image", vcpus: 2, mem_mib: 1024, disk_gib: null, state: "creating",
  last_stop: null, guest_ip: null, guest_host_key: null, idle_stop_minutes: 15,
  cloned_from: null, my_role: "editor", can_share: false,
};

it("rejects a machine detail with malformed resource fields", async () => {
  vi.stubGlobal("fetch", async () => new Response(JSON.stringify({ ...machine, mem_mib: "1024" }), { status: 200 }));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  const view = renderHook(() => useMachine("acme", "dev"), { wrapper });
  try {
    await waitFor(() => expect(view.result.current.isError).toBe(true));
    expect(view.result.current.error?.message).toMatch(/invalid machine response/i);
  } finally { view.unmount(); client.clear(); }
});

it("accepts a machine with a pending disk size", async () => {
  vi.stubGlobal("fetch", async () => new Response(JSON.stringify(machine), { status: 200 }));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  const view = renderHook(() => useMachine("acme", "dev"), { wrapper });
  try {
    await waitFor(() => expect(view.result.current.isSuccess).toBe(true));
    expect(view.result.current.data?.disk_gib).toBeNull();
  } finally { view.unmount(); client.clear(); }
});
