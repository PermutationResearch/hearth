import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

// Token reads are an external, readonly seam, separate from ownership/payment assertions.
vi.mock("../src/payments/wallet-balance", async importOriginal => ({
  ...await importOriginal<typeof import("../src/payments/wallet-balance")>(),
  readWalletBalance: vi.fn(async () => ({ amount: "0.00", symbol: "USDC" })),
}));
import { WalletConnect } from "../src/payments/WalletConnect";

const address = "0x1111111111111111111111111111111111111111";
let requests: { path: string; body: unknown }[];
let linked: boolean;
let available: boolean;
let extraLinked: boolean;
let apiFailure: "unlink" | "connect" | null;
function show() {
  return render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}><WalletConnect person="alice" /></QueryClientProvider>);
}

beforeEach(() => {
  requests = []; linked = false; extraLinked = false; apiFailure = null; available = true; delete window.ethereum;
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    requests.push({ path, body });
    if (apiFailure === "unlink" && path === "/api/v1/wallets/w1" && init.method === "DELETE") return new Response(JSON.stringify({ error: "Could not remove wallet" }), { status: 503 });
    if (apiFailure === "connect" && path === "/api/v1/wallets/challenges") return new Response(JSON.stringify({ error: "Could not start verification" }), { status: 503 });
    let result: unknown;
    if (path === "/api/v1/csrf") result = { csrf: "test" };
    else if (path === "/api/v1/wallets") result = { available, wallets: linked ? [{ id: "w1", address, chain_id: 8453 }, ...(extraLinked ? [{ id: "w2", address, chain_id: 4217 }] : [])] : [] };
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
  await userEvent.click(screen.getByRole("button", { name: "Manage wallet" }));
  await screen.findByRole("button", { name: /Unlink wallet on/ });
  expect(calls).toEqual(["eth_requestAccounts", "eth_chainId", "personal_sign"]);
  expect(requests.find(request => request.path.endsWith("/challenges"))?.body).toEqual({ address, chain_id: 8453 });
  expect(requests.find(request => request.path.endsWith("/links"))?.body).toEqual({ challenge_id: "c1", signature: `0x${"ab".repeat(65)}` });
  await userEvent.click(screen.getByRole("button", { name: /Unlink wallet on/ }));
  await waitFor(() => expect(screen.queryByRole("button", { name: /Unlink wallet on/ })).toBeNull());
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

it("leads with the linked account and keeps account settings behind Manage", async () => {
  linked = true;
  show();
  await screen.findByText("0x1111…1111");
  expect(screen.queryByRole("button", { name: "Connect wallet" })).toBeNull();
  expect(screen.queryByRole("button", { name: /Unlink wallet on/ })).toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Manage wallet" }));
  await screen.findByRole("button", { name: /Unlink wallet on/ });
  await userEvent.click(screen.getByRole("button", { name: "Back to wallet" }));
  expect(screen.queryByRole("button", { name: /Unlink wallet on/ })).toBeNull();
  expect(screen.getByText("0x1111…1111")).toBeTruthy();
});

it("can verify another browser account without unlinking the existing wallet", async () => {
  linked = true;
  const other = "0x2222222222222222222222222222222222222222";
  window.ethereum = { request: async ({ method }) => {
    if (method === "eth_requestAccounts") return [other];
    if (method === "eth_chainId") return "0x2105";
    if (method === "personal_sign") return `0x${"ab".repeat(65)}`;
    throw new Error("Unexpected request");
  } };
  show(); await screen.findByText("0x1111…1111");
  await userEvent.click(screen.getByRole("button", { name: "Manage wallet" }));
  await userEvent.click(screen.getByRole("button", { name: "Connect another wallet" }));
  await waitFor(() => expect(requests.some(item => item.path === "/api/v1/wallets/links")).toBe(true));
  expect(requests.find(item => item.path.endsWith("/challenges"))?.body).toEqual({ address: other, chain_id: 8453 });
  expect(requests.some(item => item.path === "/api/v1/wallets/w1")).toBe(false);
});


it("distinguishes verified links for the same address on different networks", async () => {
  linked = true; extraLinked = true;
  show(); await screen.findByText("0x1111…1111");
  await userEvent.click(screen.getByRole("button", { name: "Manage wallet" }));
  expect(screen.getByRole("button", { name: "Unlink wallet on Base" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Unlink wallet on Tempo" })).toBeTruthy();
});


it("keeps keyboard focus within wallet navigation when entering and leaving Manage", async () => {
  linked = true; show(); await screen.findByText("0x1111…1111");
  const manage = screen.getByRole("button", { name: "Manage wallet" });
  manage.focus(); await userEvent.keyboard("{Enter}");
  const back = screen.getByRole("button", { name: "Back to wallet" });
  expect(document.activeElement).toBe(back);
  await userEvent.keyboard("{Enter}");
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Manage wallet" }));
  const network = screen.getByRole("button", { name: "Network: Base" });
  network.focus(); await userEvent.keyboard("{Enter}");
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Back to wallet" }));
  await userEvent.keyboard("{Enter}");
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Network: Base" }));
});

it.each(["unlink", "connect"] as const)("shows a failed %s request in Manage without navigating back", async action => {
  linked = true; apiFailure = action;
  window.ethereum = { request: async ({ method }) => {
    if (method === "eth_requestAccounts") return [address];
    if (method === "eth_chainId") return "0x2105";
    throw new Error("Unexpected wallet request");
  } };
  show(); await screen.findByText("0x1111…1111");
  await userEvent.click(screen.getByRole("button", { name: "Manage wallet" }));
  await userEvent.click(screen.getByRole("button", { name: action === "unlink" ? "Unlink wallet on Base" : "Connect another wallet" }));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toBe(action === "unlink" ? "Could not remove wallet" : "Could not start verification");
  expect(screen.getByRole("button", { name: "Back to wallet" })).toBeTruthy();
  expect(requests.some(item => item.path === "/api/v1/wallets/links")).toBe(false);
});
