import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { WalletConnect } from "../src/payments/WalletConnect";

const address = "0x1111111111111111111111111111111111111111";
let requests: { path: string; body: unknown }[];
let linked: boolean;
let available: boolean;
function show() {
  return render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}><WalletConnect person="alice" /></QueryClientProvider>);
}

beforeEach(() => {
  requests = []; linked = false; available = true; delete window.ethereum;
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    requests.push({ path, body });
    let result: unknown;
    if (path === "/api/v1/csrf") result = { csrf: "test" };
    else if (path === "/api/v1/wallets") result = { available, wallets: linked ? [{ id: "w1", address, chain_id: 8453 }] : [] };
    else if (path === "/api/v1/wallets/challenges") result = { id: "c1", message: "Ownership only; no spending", expires_at: 300 };
    else if (path === "/api/v1/wallets/links") { linked = true; result = { id: "w1", address, chain_id: 8453 }; }
    else if (path === "/api/v1/wallets/w1" && init.method === "DELETE") { linked = false; result = {}; }
    else return new Response(JSON.stringify({ error: "unexpected request" }), { status: 404 });
    return new Response(JSON.stringify(result));
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); delete window.ethereum; });

it("links an account using only the server's ownership challenge and never enables spending", async () => {
  const calls: string[] = [];
  window.ethereum = { request: async ({ method, params }) => {
    calls.push(method);
    if (method === "eth_requestAccounts") return [address];
    if (method === "eth_chainId") return "0x2105";
    if (method === "personal_sign") {
      expect(params?.[1]).toBe(address);
      const encoded = String(params?.[0]).slice(2);
      expect(new TextDecoder().decode(Uint8Array.from(encoded.match(/../g) ?? [], byte => Number.parseInt(byte, 16)))).toBe("Ownership only; no spending");
      return `0x${"ab".repeat(65)}`;
    }
    throw new Error("unexpected wallet operation");
  } };
  show();
  await userEvent.click(await screen.findByRole("button", { name: "Connect wallet" }));
  await screen.findByRole("button", { name: "Unlink wallet" });
  expect(calls).toEqual(["eth_requestAccounts", "eth_chainId", "personal_sign"]);
  expect(requests.find(request => request.path.endsWith("/challenges"))?.body).toEqual({ address, chain_id: 8453 });
  expect(requests.find(request => request.path.endsWith("/links"))?.body).toEqual({ challenge_id: "c1", signature: `0x${"ab".repeat(65)}` });
  expect(screen.getByText("Spending unavailable")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Unlink wallet" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: "Unlink wallet" })).toBeNull());
});

it("offers no wallet action when the operator has not configured proof verification", async () => {
  available = false;
  const provider = vi.fn(); window.ethereum = { request: provider };
  show();
  await waitFor(() => expect(requests.some(request => request.path === "/api/v1/wallets")).toBe(true));
  expect(screen.queryByRole("button", { name: "Connect wallet" })).toBeNull();
  expect(provider).not.toHaveBeenCalled();
});

it("keeps a rejected wallet request unlinked", async () => {
  window.ethereum = { request: async () => { throw new Error("User declined"); } };
  show();
  await userEvent.click(await screen.findByRole("button", { name: "Connect wallet" }));
  await screen.findByText("User declined");
  expect(requests.some(request => request.path.endsWith("/links"))).toBe(false);
});
