import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { formatTokenBalance, readWalletBalance } from "../src/payments/wallet-balance";
import { useWalletBalance } from "../src/payments/useWalletBalance";

const alice = "0x1111111111111111111111111111111111111111";
const bob = "0x2222222222222222222222222222222222222222";
const clients: QueryClient[] = [];
type Call = { url: string; init: RequestInit; method: string; params: unknown[] };
let calls: Call[];
function reply(result: unknown) { return new Response(JSON.stringify({ jsonrpc: "2.0", id: 1, result })); }
function record(input: RequestInfo | URL, init?: RequestInit) {
  const body = JSON.parse(String(init?.body));
  const call = { url: String(input), init: init ?? {}, method: String(body.method), params: body.params };
  calls.push(call);
  return call;
}
function wrapper() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  clients.push(client);
  return ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
}
beforeEach(() => { calls = []; });
afterEach(async () => {
  cleanup();
  await Promise.all(clients.map(client => client.cancelQueries()));
  clients.splice(0).forEach(client => client.clear());
  vi.unstubAllGlobals();
});

it("reads the configured token only after verifying the public RPC chain", async () => {
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = record(input, init);
    return reply(call.method === "eth_chainId" ? "0x2105" : "0x1f4");
  });
  expect(await readWalletBalance(alice, 8453)).toEqual({ amount: "0.0005", symbol: "USDC" });
  expect(calls.map(call => call.method)).toEqual(["eth_chainId", "eth_call"]);
  expect(calls.every(call => call.url === "https://mainnet.base.org" && call.init.credentials === "omit")).toBe(true);
  expect(calls[1].params).toEqual([{ to: "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913", data: `0x70a08231${alice.slice(2).padStart(64, "0")}` }, "latest"]);
});

it("rejects a mismatched network before asking for an asset balance", async () => {
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    record(input, init); return reply("0x1");
  });
  await expect(readWalletBalance(alice, 8453)).rejects.toThrow("network");
  expect(calls.map(call => call.method)).toEqual(["eth_chainId"]);
});

it.each(["0x", "not-hex", `0x${"f".repeat(65)}`])("does not turn malformed token data %s into a zero balance", async value => {
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = record(input, init); return reply(call.method === "eth_chainId" ? "0x2105" : value);
  });
  await expect(readWalletBalance(alice, 8453)).rejects.toThrow("balance");
});

it("does not perform a request for an unsupported network or invalid address", async () => {
  const fetcher = vi.fn(); vi.stubGlobal("fetch", fetcher);
  await expect(readWalletBalance(alice, 84532)).rejects.toThrow("supported");
  await expect(readWalletBalance("not-a-wallet", 8453)).rejects.toThrow("address");
  expect(fetcher).not.toHaveBeenCalled();
});

it("joins cancellation before a delayed chain response can cause an asset request", async () => {
  const controller = new AbortController();
  let resolve!: (response: Response) => void;
  const delayed = new Promise<Response>(done => { resolve = done; });
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => { record(input, init); return delayed; });
  const read = readWalletBalance(alice, 8453, { signal: controller.signal });
  controller.abort(); resolve(reply("0x2105"));
  await expect(read).rejects.toMatchObject({ name: "AbortError" });
  expect(calls.map(call => call.method)).toEqual(["eth_chainId"]);
});

it.each([[0n, "0.00"], [1n, "0.000001"], [500n, "0.0005"], [1_000_000n, "1.00"], [123_456_789_123n, "123,456.789123"]])("formats %s token atoms without a fiat conversion", (atoms, expected) => {
  expect(formatTokenBalance(atoms)).toBe(expected);
});

it("keeps an unresolved or unsupported hook selection honest without network requests", () => {
  const fetcher = vi.fn(); vi.stubGlobal("fetch", fetcher);
  const { result, rerender } = renderHook(({ address, chainId }) => useWalletBalance(address, chainId), { initialProps: { address: null as string | null, chainId: 8453 }, wrapper: wrapper() });
  expect(result.current).toMatchObject({ status: "idle", amount: null, symbol: null });
  rerender({ address: alice, chainId: 84532 });
  expect(result.current).toMatchObject({ status: "unsupported", amount: null, symbol: null });
  expect(fetcher).not.toHaveBeenCalled();
});

it("never carries one account or network balance into another selection", async () => {
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = record(input, init);
    if (call.method === "eth_chainId") return reply(call.url.includes("tempo") ? "0x1079" : "0x2105");
    return reply(call.url.includes("tempo") ? "0x2625a0" : "0x1312d0");
  });
  const { result, rerender } = renderHook(({ address, chainId }) => useWalletBalance(address, chainId), { initialProps: { address: alice, chainId: 8453 }, wrapper: wrapper() });
  await waitFor(() => expect(result.current).toMatchObject({ status: "ready", amount: "1.25", symbol: "USDC" }));
  rerender({ address: bob, chainId: 4217 });
  expect(result.current.amount).toBeNull();
  await waitFor(() => expect(result.current).toMatchObject({ status: "ready", amount: "2.50", symbol: "USDC.e" }));
  rerender({ address: alice, chainId: 8453 });
  expect(result.current).toMatchObject({ status: "ready", amount: "1.25", symbol: "USDC" });
  expect(calls).toHaveLength(4);
});

it("cancels an old account read and ignores its late response", async () => {
  let release!: (response: Response) => void;
  const delayed = new Promise<Response>(resolve => { release = resolve; });
  const oldRequest: { signal?: AbortSignal } = {};
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = record(input, init);
    if (call.method === "eth_chainId") return reply("0x2105");
    if (JSON.stringify(call.params).includes(alice.slice(2))) { oldRequest.signal = init?.signal ?? undefined; return delayed; }
    return reply("0x1e8480");
  });
  const { result, rerender } = renderHook(({ address }) => useWalletBalance(address, 8453), { initialProps: { address: alice }, wrapper: wrapper() });
  await waitFor(() => expect(calls).toHaveLength(2));
  rerender({ address: bob });
  await waitFor(() => expect(result.current).toMatchObject({ status: "ready", amount: "2.00" }));
  expect(oldRequest.signal?.aborted).toBe(true);
  await act(async () => { release(reply("0xf4240")); await delayed; });
  expect(result.current).toMatchObject({ status: "ready", amount: "2.00" });
});

it("shows an RPC failure as unavailable until an explicit refresh succeeds", async () => {
  let failed = false;
  vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
    const call = record(input, init);
    if (!failed) { failed = true; return new Response("Unavailable", { status: 503 }); }
    return reply(call.method === "eth_chainId" ? "0x2105" : `0x${17_230_000n.toString(16)}`);
  });
  const { result } = renderHook(() => useWalletBalance(alice, 8453), { wrapper: wrapper() });
  await waitFor(() => expect(result.current).toMatchObject({ status: "error", amount: null }));
  expect(calls).toHaveLength(1);
  act(() => { result.current.refresh(); });
  await waitFor(() => expect(result.current).toMatchObject({ status: "ready", amount: "17.23", symbol: "USDC" }));
  expect(calls).toHaveLength(3);
});

it("uses only the injected provider's read methods without a cross-origin fetch", async () => {
  const fetcher = vi.fn(); vi.stubGlobal("fetch", fetcher);
  const methods: string[] = [];
  const provider = { request: async ({ method }: { method: string }) => {
    methods.push(method); return method === "eth_chainId" ? "0x2105" : "0x1312d0";
  } };
  expect(await readWalletBalance(alice, 8453, { provider })).toEqual({ amount: "1.25", symbol: "USDC" });
  expect(methods).toEqual(["eth_chainId", "eth_call", "eth_chainId"]);
  expect(fetcher).not.toHaveBeenCalled();
});

it("refuses an injected provider on the wrong network before reading its token", async () => {
  const fetcher = vi.fn(); vi.stubGlobal("fetch", fetcher);
  const request = vi.fn().mockResolvedValue("0x1");
  await expect(readWalletBalance(alice, 8453, { provider: { request } })).rejects.toThrow("network");
  expect(request).toHaveBeenCalledTimes(1);
  expect(fetcher).not.toHaveBeenCalled();
});

it("does not label a provider balance after its network changes during the read", async () => {
  vi.stubGlobal("fetch", vi.fn());
  const request = vi.fn().mockResolvedValueOnce("0x2105").mockResolvedValueOnce("0x1312d0").mockResolvedValueOnce("0x1079");
  await expect(readWalletBalance(alice, 8453, { provider: { request } })).rejects.toThrow("network changed");
});

it("finishes cancellation and consumes a late unabortable provider rejection", async () => {
  vi.stubGlobal("fetch", vi.fn());
  const controller = new AbortController();
  let reject!: (error: Error) => void;
  const delayed = new Promise<string>((_, fail) => { reject = fail; });
  const request = vi.fn().mockResolvedValueOnce("0x2105").mockImplementationOnce(() => delayed);
  const read = readWalletBalance(alice, 8453, { provider: { request }, signal: controller.signal });
  await waitFor(() => expect(request).toHaveBeenCalledTimes(2));
  const cancelled = expect(read).rejects.toMatchObject({ name: "AbortError" });
  controller.abort(); await cancelled;
  const consumed = delayed.catch(() => {});
  reject(new Error("Late provider failure")); await consumed;
  expect(request).toHaveBeenCalledTimes(2);
});

it("does not start provider or public reads while a wallet selection is disabled", () => {
  const fetcher = vi.fn(); vi.stubGlobal("fetch", fetcher);
  const request = vi.fn();
  const { result } = renderHook(() => useWalletBalance(alice, 8453, { provider: { request }, enabled: false }), { wrapper: wrapper() });
  expect(result.current).toMatchObject({ status: "idle", amount: null, symbol: null });
  expect(request).not.toHaveBeenCalled(); expect(fetcher).not.toHaveBeenCalled();
});

it("never lets an old provider read replace the selected account's balance", async () => {
  const fetcher = vi.fn(); vi.stubGlobal("fetch", fetcher);
  let release!: (value: string) => void;
  const delayed = new Promise<string>(resolve => { release = resolve; });
  const request = vi.fn(async ({ method, params }: { method: string; params?: unknown[] }) => {
    if (method === "eth_chainId") return "0x2105";
    if (JSON.stringify(params).includes(alice.slice(2))) return delayed;
    return "0x1e8480";
  });
  const provider = { request };
  const { result, rerender } = renderHook(({ address }) => useWalletBalance(address, 8453, { provider }), { initialProps: { address: alice }, wrapper: wrapper() });
  await waitFor(() => expect(request).toHaveBeenCalledTimes(2));
  rerender({ address: bob });
  await waitFor(() => expect(result.current).toMatchObject({ status: "ready", amount: "2.00" }));
  await act(async () => { release("0xf4240"); await delayed; });
  expect(result.current).toMatchObject({ status: "ready", amount: "2.00" });
  expect(fetcher).not.toHaveBeenCalled();
});
