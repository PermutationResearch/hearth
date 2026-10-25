import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, useRoutes } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { routes } from "../src/routes";

vi.mock("../src/payments/wallet-balance", async importOriginal => ({
  ...await importOriginal<typeof import("../src/payments/wallet-balance")>(),
  readWalletBalance: vi.fn(async () => ({ amount: "0.00", symbol: "USDC" })),
}));
const address = "0x1111111111111111111111111111111111111111";
let paths: string[];
let methods: string[];
let linked: boolean;
let verifierAvailable: boolean;
let accountFailure: boolean;
function show() {
  function Page() { return useRoutes(routes); }
  return render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } })}><MemoryRouter initialEntries={["/account/wallet"]}><Page /></MemoryRouter></QueryClientProvider>);
}
beforeEach(() => {
  paths = []; methods = []; linked = false; verifierAvailable = true; accountFailure = false; localStorage.clear();
  window.ethereum = { request: async ({ method, params }) => {
    methods.push(method);
    if (method === "eth_requestAccounts") return [address];
    if (method === "eth_chainId") return "0x2105";
    if (method === "personal_sign") {
      expect(params?.[1]).toBe(address);
      const encoded = String(params?.[0]).slice(2);
      expect(new TextDecoder().decode(Uint8Array.from(encoded.match(/../g) ?? [], byte => Number.parseInt(byte, 16)))).toBe("Verify this signed-in Hearth account only");
      return `0x${"ab".repeat(65)}`;
    }
    throw new Error("Unexpected wallet method");
  } };
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    paths.push(path);
    let data: unknown;
    if (path === "/api/v1/me") {
      if (accountFailure) return new Response(JSON.stringify({ error: "Account unavailable" }), { status: 503 });
      data = { user: { id: "signed-in-person-42", email: "person@example.test", display_name: "Signed-in Person", instance_admin: false, issuer: "https://identity.test" }, teams: [], login: "person" };
    } else if (path === "/api/v1/me/notifications") data = { unread: 0, items: [] };
    else if (path === "/api/v1/wallets") data = { available: verifierAvailable, wallets: linked ? [{ id: "link-42", address, chain_id: 8453 }] : [] };
    else if (path === "/api/v1/csrf") data = { csrf: "account-wallet-test" };
    else if (path === "/api/v1/wallets/challenges") data = { id: "challenge-42", message: "Verify this signed-in Hearth account only", expires_at: 300 };
    else if (path === "/api/v1/wallets/links") { linked = true; data = { id: "link-42", address, chain_id: 8453 }; }
    else return new Response(JSON.stringify({ error: "Unexpected API request" }), { status: 404 });
    expect(init.method === "POST" && /purchases/.test(path)).toBe(false);
    return new Response(JSON.stringify(data));
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); delete window.ethereum; });

it("loads the signed-in person's wallet and verifies ownership without a team, machine or thread", async () => {
  show();
  await screen.findByRole("heading", { name: "Wallet" });
  expect(screen.getByRole("link", { name: "Wallet" }).getAttribute("href")).toBe("/account/wallet");
  await userEvent.click(await screen.findByRole("button", { name: "Connect wallet" }));
  await screen.findByText("Verified in Hearth");
  await screen.findByText("Use this wallet for paid tools in a conversation.");
  expect(screen.queryByText(/Paid tools are not configured/)).toBeNull();
  expect(paths).toContain("/api/v1/me");
  expect(paths).toContain("/api/v1/wallets/challenges");
  expect(paths).toContain("/api/v1/wallets/links");
  expect(paths.some(path => /\/threads|\/machines|\/purchases/.test(path))).toBe(false);
  expect(methods).toEqual(["eth_requestAccounts", "eth_chainId", "personal_sign"]);
  expect(screen.queryByText(/Only the thread owner/)).toBeNull();
});

it("explains an unavailable wallet verifier without requiring workspace setup", async () => {
  verifierAvailable = false; show();
  await screen.findByText("Wallet verification is not configured for this workspace.");
  expect(screen.queryByRole("button", { name: "Connect wallet" })).toBeNull();
  expect(methods).toEqual([]);
});

it("does not request wallet data when the authenticated account cannot load", async () => {
  accountFailure = true; show();
  await screen.findByRole("alert");
  await waitFor(() => expect(paths).toContain("/api/v1/me"));
  expect(paths).not.toContain("/api/v1/wallets");
  expect(methods).toEqual([]);
});
