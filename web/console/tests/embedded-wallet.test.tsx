import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

// Token reads are an external, readonly seam, separate from ownership/payment assertions.
vi.mock("../src/payments/wallet-balance", async importOriginal => ({
  ...await importOriginal<typeof import("../src/payments/wallet-balance")>(),
  readWalletBalance: vi.fn(async () => ({ amount: "0.00", symbol: "USDC" })),
}));
import { WalletConnect } from "../src/payments/WalletConnect";
import { PurchaseControls } from "../src/payments/PurchaseControls";
import { WalletRuntimeProvider } from "../src/payments/WalletRuntime";

const sdk = vi.hoisted(() => ({
  linkedWallet: null as boolean | null, userResolved: true, version: 0, failInit: false, walletsReady: true, authenticated: false, walletPresent: false, user: "privy-alice", chain: 8453,
  listeners: new Set<() => void>(), configs: [] as Record<string, unknown>[], calls: [] as string[],
  pendingProof: null as Promise<string> | null, pendingOwnership: null as Promise<string> | null,
  walletAddresses: [] as string[],
  login: vi.fn(), logout: vi.fn(), create: vi.fn(), switchChain: vi.fn(), provider: vi.fn(),
}));
vi.mock("@privy-io/react-auth", async () => {
  const React = await import("react");
  function subscribe(listener: () => void) { sdk.listeners.add(listener); return () => { sdk.listeners.delete(listener); }; }
  function read() { React.useSyncExternalStore(subscribe, () => sdk.version); }
  return {
    PrivyProvider: ({ children, config }: { children: React.ReactNode; config: Record<string, unknown> }) => {
      React.useEffect(() => { sdk.configs.push(config); }, [config]);
      if (sdk.failInit) throw new Error("SDK initialization failed");
      return children;
    },
    usePrivy: () => { read(); return { ready: true, authenticated: sdk.authenticated, user: sdk.authenticated && sdk.userResolved ? { id: sdk.user, linkedAccounts: (sdk.linkedWallet ?? sdk.walletPresent) ? sdk.walletAddresses.map((address, walletIndex) => ({ type: "wallet", walletClientType: "privy", chainType: "ethereum", address, walletIndex })) : [] } : null, error: null, login: sdk.login, logout: sdk.logout }; },
    useWallets: () => { read(); return { ready: sdk.walletsReady, wallets: sdk.walletPresent && sdk.authenticated ? sdk.walletAddresses.map(address => ({ address, walletClientType: "privy", switchChain: sdk.switchChain, getEthereumProvider: sdk.provider })) : [] }; },
    useCreateWallet: () => ({ createWallet: sdk.create }),
  };
});

const address = "0x1111111111111111111111111111111111111111";
const token = "0x2222222222222222222222222222222222222222";
const recipient = "0x3333333333333333333333333333333333333333";
const signature = `0x${"ab".repeat(65)}`;
const transaction = `0x${"cd".repeat(32)}`;
let linked: boolean;
let requests: string[];
let protocol: "x402" | "mpp";
let purchase: Record<string, unknown> | null;
let holdChallenge: Promise<void> | null;
function emit() { sdk.version++; sdk.listeners.forEach(listener => listener()); }
function shell(children: React.ReactNode, appId = "public-app-id") {
  return render(<QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } })}>
    <WalletRuntimeProvider appId={appId}>{children}</WalletRuntimeProvider>
  </QueryClientProvider>);
}
function Draft() { const [text, setText] = useState(""); return <input aria-label="Draft" value={text} onChange={event => setText(event.target.value)} />; }
async function manage() {
  if (!screen.queryByLabelText("Wallet source")) await userEvent.click(screen.getByRole("button", { name: "Manage wallet" }));
}
async function enable() {
  await manage();
  await userEvent.selectOptions(await screen.findByLabelText("Wallet source"), "embedded");
  await screen.findByRole("button", { name: /^(Sign in to wallet|Create wallet|Use this wallet|Retry embedded wallet)$/ }, { timeout: 10_000 });
}
async function selectEmbedded() {
  await enable();
  await userEvent.click(await screen.findByRole("button", { name: "Use this wallet" }));
  await screen.findByText(/^(Ready to verify|Verified in Hearth)$/);
}
function quote(id: string) {
  const expiresAt = Math.floor(Date.now() / 1000) + 300;
  return { id, thread_id: "t1", service_id: "research", service_name: "Research", mode: "retail", protocol, wallet_id: "w1", wallet_address: address, chain_id: 8453, state: "quoted", quote: {
    protocol, network: "eip155:8453", asset: token, recipient, amount: "15000", expiresAt, requestDigest: "a".repeat(64), offerDigest: "b".repeat(64),
  }, retail: null, signing: null, receipt: null, result: null, error: null };
}
function instruction() {
  if (protocol === "mpp") return { method: "eth_sendTransaction", broadcasts: true, params: [{ from: address, to: token, chainId: "0x2105", value: "0x0", data: `0x95777d59${recipient.slice(2).padStart(64, "0")}${BigInt(15000).toString(16).padStart(64, "0")}${"ab".repeat(32)}` }] };
  return { method: "eth_signTypedData_v4", broadcasts: false, params: [address, JSON.stringify({ primaryType: "TransferWithAuthorization", domain: { name: "USD Coin", version: "2", chainId: 8453, verifyingContract: token }, types: { TransferWithAuthorization: [
    { name: "from", type: "address" }, { name: "to", type: "address" }, { name: "value", type: "uint256" }, { name: "validAfter", type: "uint256" }, { name: "validBefore", type: "uint256" }, { name: "nonce", type: "bytes32" },
  ] }, message: { from: address, to: recipient, value: "15000", validAfter: "0", validBefore: String((purchase!.quote as { expiresAt: number }).expiresAt), nonce: `0x${"ab".repeat(32)}` } })] };
}
beforeEach(() => {
  sdk.walletAddresses = [address];
  sdk.linkedWallet = null; sdk.userResolved = true; sdk.failInit = false; sdk.walletsReady = true; sdk.authenticated = false; sdk.walletPresent = false; sdk.user = "privy-alice"; sdk.chain = 8453; sdk.configs = []; sdk.calls = []; sdk.pendingProof = null; sdk.pendingOwnership = null;
  sdk.login.mockReset().mockImplementation(() => { sdk.authenticated = true; emit(); });
  sdk.logout.mockReset().mockImplementation(async () => { sdk.authenticated = false; emit(); });
  sdk.create.mockReset().mockImplementation(async () => { sdk.walletPresent = true; emit(); return { address }; });
  sdk.switchChain.mockReset().mockImplementation(async (chain: number) => { sdk.chain = chain; });
  sdk.provider.mockReset().mockResolvedValue({ request: async ({ method }: { method: string }) => {
    sdk.calls.push(method);
    if (method === "eth_accounts" || method === "eth_requestAccounts") return [address];
    if (method === "eth_chainId") return `0x${sdk.chain.toString(16)}`;
    if (method === "personal_sign") return sdk.pendingOwnership ?? signature;
    if (method === "eth_signTypedData_v4") return sdk.pendingProof ?? signature;
    if (method === "eth_sendTransaction") return sdk.pendingProof ?? transaction;
    throw new Error("Unexpected wallet request");
  } });
  linked = false; requests = []; protocol = "x402"; purchase = null; holdChallenge = null; localStorage.clear();
  window.ethereum = { request: vi.fn(async () => { throw new Error("Injected wallet must not be used"); }) };
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    requests.push(path); const body = init.body ? JSON.parse(String(init.body)) : {};
    let value: unknown;
    if (path === "/api/v1/csrf") value = { csrf: "test" };
    else if (path === "/api/v1/wallets") value = { available: true, wallets: linked ? [{ id: "w1", address, chain_id: 8453 }] : [] };
    else if (path === "/api/v1/wallets/challenges") { await holdChallenge; value = { id: "c1", message: "Ownership only", expires_at: 300 }; }
    else if (path === "/api/v1/wallets/links") { linked = true; value = { id: "w1", address, chain_id: 8453 }; }
    else if (path === "/api/v1/payment-services") value = { available: true, services: [{ id: "research", name: "Research", mode: "retail", protocol, network: "eip155:8453", asset: token, recipient, max_amount: "20000" }] };
    else if (path === "/api/v1/threads/t1/purchases" && init.method === "POST") { purchase = quote(body.id); value = purchase; }
    else if (path === "/api/v1/threads/t1/purchases") value = { purchases: purchase ? [purchase] : [] };
    else if (path.endsWith("/approve")) { purchase = { ...purchase, state: protocol === "mpp" ? "submitted" : "approved", signing: instruction() }; value = purchase; }
    else if (path.endsWith("/submit")) { purchase = { ...purchase, state: "completed", receipt: { reference: transaction }, result: "delivered" }; value = purchase; }
    else if (path.endsWith("/cancel")) { purchase = { ...purchase, state: protocol === "mpp" ? "uncertain" : "cancelled" }; value = purchase; }
    else return new Response(JSON.stringify({ error: "Unexpected API request" }), { status: 404 });
    return new Response(JSON.stringify(value));
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); delete window.ethereum; });

it("does not mount or call the embedded SDK when no public app ID is configured", async () => {
  shell(<WalletConnect person="alice" />, "");
  await screen.findByRole("button", { name: "Connect wallet" });
  expect(screen.queryByLabelText("Wallet source")).toBeNull();
  expect(sdk.configs).toEqual([]); expect(sdk.login).not.toHaveBeenCalled(); expect(sdk.create).not.toHaveBeenCalled();
});

it("loads the wallet only on source selection and requires separate login and creation actions", async () => {
  shell(<><Draft /><WalletConnect person="alice" /></>);
  await userEvent.type(screen.getByLabelText("Draft"), "keep this draft");
  expect(sdk.configs).toEqual([]);
  await enable();
  await screen.findByRole("button", { name: "Sign in to wallet" }, { timeout: 10_000 });
  expect(sdk.login).not.toHaveBeenCalled(); expect(sdk.create).not.toHaveBeenCalled();
  await userEvent.click(screen.getByRole("button", { name: "Sign in to wallet" }));
  await screen.findByRole("button", { name: "Create wallet" });
  expect(sdk.create).not.toHaveBeenCalled();
  await userEvent.click(screen.getByRole("button", { name: "Create wallet" }));
  await screen.findByRole("button", { name: "Use this wallet" });
  expect(sdk.calls).toEqual([]); expect(requests.some(path => path.endsWith("/links"))).toBe(false);
  expect(screen.getByLabelText<HTMLInputElement>("Draft").value).toBe("keep this draft");
  const config = sdk.configs[0] as { embeddedWallets: { ethereum: { createOnLogin: string }; showWalletUIs: boolean }; supportedChains: { id: number; rpcUrls: { privyWalletOverride: { http: string[] } } }[] };
  expect(config.embeddedWallets.ethereum.createOnLogin).toBe("off"); expect(config.embeddedWallets.showWalletUIs).toBe(true);
  expect(config.supportedChains.map(chain => chain.id)).toEqual([8453, 84532, 4217, 42431]);
  expect(config.supportedChains.map(chain => chain.rpcUrls.privyWalletOverride.http[0])).toEqual(["https://mainnet.base.org", "https://sepolia.base.org", "https://rpc.tempo.xyz", "https://rpc.moderato.tempo.xyz"]);
});



it("offers wallet sign-in before wallet accounts have initialized", async () => {
  sdk.walletsReady = false;
  shell(<WalletConnect person="alice" />);
  await manage();
  await userEvent.selectOptions(await screen.findByLabelText("Wallet source"), "embedded");
  await waitFor(() => expect(sdk.configs.length).toBe(1), { timeout: 10_000 });
  expect(screen.queryByRole("button", { name: "Sign in to wallet" })).not.toBeNull();
  await userEvent.click(screen.getByRole("button", { name: "Sign in to wallet" }));
  expect(sdk.login).toHaveBeenCalledOnce();
  await screen.findByRole("button", { name: "Create wallet" });
  expect(sdk.create).not.toHaveBeenCalled();
}, 15_000);

it("preserves the chat and lets the user retry an embedded SDK initialization failure", async () => {
  sdk.failInit = true;
  const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
  try {
    shell(<><Draft /><WalletConnect person="alice" /></>);
    await userEvent.type(screen.getByLabelText("Draft"), "keep the chat");
    await enable();
    await screen.findByText("The embedded wallet could not start. Retry it or use a browser wallet.");
    expect(screen.getByLabelText<HTMLInputElement>("Draft").value).toBe("keep the chat");
    sdk.failInit = false;
    await userEvent.click(screen.getByRole("button", { name: "Retry embedded wallet" }));
    await screen.findByRole("button", { name: "Sign in to wallet" }, { timeout: 10_000 });
    expect(sdk.login).not.toHaveBeenCalled();
  } finally { consoleError.mockRestore(); }
});

it("links the explicitly selected embedded account and network through Hearth ownership proof", async () => {
  sdk.authenticated = true; sdk.walletPresent = true;
  shell(<WalletConnect person="alice" />);
  await enable();
  await manage();
  await userEvent.selectOptions(await screen.findByLabelText("Wallet network"), "4217");
  await userEvent.click(screen.getByRole("button", { name: "Apply changes" }));
  await screen.findByText("Ready to verify");
  expect(sdk.switchChain).toHaveBeenCalledWith(4217); expect(sdk.calls).toEqual([]);
  await userEvent.click(screen.getByRole("button", { name: "Connect wallet" }));
  await manage();
  await screen.findByRole("button", { name: /Unlink wallet on/ });
  expect(sdk.calls).toEqual(["eth_requestAccounts", "eth_chainId", "personal_sign"]);
  expect(window.ethereum!.request).not.toHaveBeenCalled();
});

it("does not sign a late ownership challenge after the wallet source changes", async () => {
  sdk.authenticated = true; sdk.walletPresent = true;
  let release!: () => void; holdChallenge = new Promise<void>(resolve => { release = resolve; });
  shell(<WalletConnect person="alice" />); await selectEmbedded();
  await userEvent.click(screen.getByRole("button", { name: "Connect wallet" }));
  await waitFor(() => expect(requests).toContain("/api/v1/wallets/challenges"));
  await manage();
  await userEvent.selectOptions(screen.getByLabelText("Wallet source"), "injected");
  await act(async () => { release(); });
  await screen.findByText("Wallet selection changed. Connect the selected wallet again.");
  expect(sdk.calls).not.toContain("personal_sign"); expect(requests).not.toContain("/api/v1/wallets/links");
});


it("uncovers an ownership prompt if Payments was opened while the challenge was pending", async () => {
  sdk.authenticated = true; sdk.walletPresent = true;
  let releaseChallenge!: () => void;
  let releaseProof!: (proof: string) => void;
  holdChallenge = new Promise<void>(resolve => { releaseChallenge = resolve; });
  sdk.pendingOwnership = new Promise<string>(resolve => { releaseProof = resolve; });
  shell(<PurchaseControls person="alice" thread="t1" />); await selectEmbedded();
  await userEvent.click(screen.getByRole("button", { name: "Connect wallet" }));
  await waitFor(() => expect(requests).toContain("/api/v1/wallets/challenges"));
  await userEvent.click(screen.getByRole("button", { name: "Payments" }));
  await screen.findByRole("dialog", { name: "Payments" });
  await act(async () => { releaseChallenge(); });
  await waitFor(() => expect(sdk.calls).toContain("personal_sign"));
  expect(screen.queryByRole("dialog", { name: "Payments" })).toBeNull();
  await act(async () => { releaseProof(signature); });
  await screen.findByRole("dialog", { name: "Payments" });
  expect(requests).toContain("/api/v1/wallets/links");
});

it("clears the active provider on wallet sign-out without invoking a signature", async () => {
  sdk.authenticated = true; sdk.walletPresent = true;
  shell(<WalletConnect person="alice" />); await selectEmbedded();
  await manage();
  await userEvent.click(screen.getByRole("button", { name: "Sign out of wallet" }));
  await screen.findByRole("button", { name: "Sign in to wallet" }, { timeout: 10_000 });
  expect(screen.queryByRole("button", { name: "Connect wallet" })).toBeNull();
  expect(sdk.calls).toEqual([]); expect(requests).not.toContain("/api/v1/wallets/challenges");
});

it.each(["x402", "mpp"] as const)("keeps %s payment accounting tied to the original provider selection", async rail => {
  sdk.authenticated = true; sdk.walletPresent = true; linked = true; protocol = rail;
  let release!: (proof: string) => void; sdk.pendingProof = new Promise<string>(resolve => { release = resolve; });
  shell(<PurchaseControls person="alice" thread="t1" />); await selectEmbedded();
  await userEvent.click(screen.getByRole("button", { name: "Payments" }));
  await userEvent.click(await screen.findByRole("button", { name: "Get quote" }));
  await userEvent.click(await screen.findByRole("button", { name: "Approve and pay" }));
  await waitFor(() => expect(sdk.calls).toContain(rail === "x402" ? "eth_signTypedData_v4" : "eth_sendTransaction"));
  expect(screen.queryByRole("dialog", { name: "Payments" })).toBeNull();
  await manage();
  await userEvent.selectOptions(screen.getByLabelText("Wallet source"), "injected");
  await act(async () => { release(rail === "x402" ? signature : transaction); });
  if (rail === "x402") {
    await waitFor(() => expect(requests.some(path => path.endsWith("/cancel"))).toBe(true));
    expect(requests.some(path => path.endsWith("/submit"))).toBe(false);
  } else {
    await screen.findByText("delivered"); expect(requests.some(path => path.endsWith("/submit"))).toBe(true);
  }
  expect(window.ethereum!.request).not.toHaveBeenCalled();
});


it("allows explicit embedded creation while external connectors remain unready", async () => {
  sdk.authenticated = true; sdk.walletsReady = false;
  shell(<WalletConnect person="alice" />);
  await manage();
  await userEvent.selectOptions(await screen.findByLabelText("Wallet source"), "embedded");
  await screen.findByRole("button", { name: "Create wallet" });
  expect(sdk.create).not.toHaveBeenCalled();
  await userEvent.click(screen.getByRole("button", { name: "Create wallet" }));
  await screen.findByRole("button", { name: "Use this wallet" });
  expect(sdk.calls).toEqual([]);
});

it("waits for a linked embedded account's connected provider rather than external connectors", async () => {
  sdk.authenticated = true; sdk.walletsReady = false; sdk.linkedWallet = true;
  shell(<WalletConnect person="alice" />);
  await manage();
  await userEvent.selectOptions(await screen.findByLabelText("Wallet source"), "embedded");
  await screen.findByText("Loading wallet accounts…");
  expect(screen.queryByRole("button", { name: "Create wallet" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Use this wallet" })).toBeNull();
  await act(async () => { sdk.walletPresent = true; emit(); });
  await userEvent.click(await screen.findByRole("button", { name: "Use this wallet" }));
  await screen.findByText("Ready to verify");
  expect(sdk.calls).toEqual([]);
});

it("does not offer creation before the authenticated user has resolved", async () => {
  sdk.authenticated = true; sdk.walletsReady = false; sdk.userResolved = false;
  shell(<WalletConnect person="alice" />);
  await manage();
  await userEvent.selectOptions(await screen.findByLabelText("Wallet source"), "embedded");
  await screen.findByText("Loading wallet accounts…");
  expect(screen.queryByRole("button", { name: "Create wallet" })).toBeNull();
  await act(async () => { sdk.userResolved = true; emit(); });
  await screen.findByRole("button", { name: "Create wallet" });
  expect(sdk.create).not.toHaveBeenCalled();
});


it("does not sign a late ownership challenge after its embedded metadata disappears", async () => {
  sdk.authenticated = true; sdk.walletPresent = true;
  let release!: () => void; holdChallenge = new Promise<void>(resolve => { release = resolve; });
  shell(<WalletConnect person="alice" />); await selectEmbedded();
  await userEvent.click(screen.getByRole("button", { name: "Connect wallet" }));
  await waitFor(() => expect(requests).toContain("/api/v1/wallets/challenges"));
  await act(async () => { sdk.linkedWallet = false; emit(); });
  await act(async () => { release(); });
  await screen.findByText("Wallet selection changed. Connect the selected wallet again.");
  expect(sdk.calls).not.toContain("personal_sign");
  expect(requests).not.toContain("/api/v1/wallets/links");
});


it("applies a network change explicitly and keeps cancelled settings on the active network", async () => {
  sdk.authenticated = true; sdk.walletPresent = true;
  shell(<WalletConnect person="alice" />); await selectEmbedded();
  await manage();
  await userEvent.selectOptions(screen.getByLabelText("Wallet network"), "4217");
  await userEvent.click(screen.getByRole("button", { name: "Back to wallet" }));
  expect(screen.getByRole("button", { name: "Network: Base" })).toBeTruthy();
  expect(sdk.switchChain).toHaveBeenCalledTimes(1);
  await manage();
  await userEvent.selectOptions(screen.getByLabelText("Wallet network"), "4217");
  await userEvent.click(screen.getByRole("button", { name: "Apply changes" }));
  await screen.findByText("Ready to verify");
  expect(screen.getByRole("button", { name: "Network: Tempo" })).toBeTruthy();
  expect(sdk.switchChain).toHaveBeenLastCalledWith(4217);
  expect(sdk.calls).toEqual([]);
  expect(requests).not.toContain("/api/v1/wallets/challenges");
});

it("can apply the account that arrives while wallet settings are open", async () => {
  sdk.authenticated = true; sdk.linkedWallet = true;
  shell(<WalletConnect person="alice" />);
  await manage();
  await userEvent.selectOptions(screen.getByLabelText("Wallet source"), "embedded");
  await screen.findByText("Loading wallet accounts…");
  await manage();
  const back = screen.getByRole("button", { name: "Back to wallet" });
  expect(document.activeElement).toBe(back);
  await act(async () => { sdk.walletPresent = true; emit(); });
  expect(document.activeElement).toBe(back);
  const apply = await screen.findByRole("button", { name: "Apply changes" });
  expect(apply.getAttribute("disabled")).toBeNull();
  await userEvent.click(apply);
  await screen.findByText("Ready to verify");
  expect(sdk.switchChain).toHaveBeenCalledWith(8453);
  expect(sdk.calls).toEqual([]);
});


it("restores the active account and network when a new thread wallet view mounts", async () => {
  sdk.authenticated = true; sdk.walletPresent = true;
  const second = "0x2222222222222222222222222222222222222222";
  sdk.walletAddresses = [address, second];
  function ThreadWallet() {
    const [thread, setThread] = useState(1);
    return <><button onClick={() => setThread(2)}>Next thread</button><WalletConnect key={thread} person="alice" /></>;
  }
  shell(<ThreadWallet />); await enable(); await manage();
  await userEvent.selectOptions(screen.getByLabelText("Embedded account"), second);
  await userEvent.selectOptions(screen.getByLabelText("Wallet network"), "4217");
  await userEvent.click(screen.getByRole("button", { name: "Apply changes" }));
  await screen.findByText("Ready to verify");
  await userEvent.click(screen.getByRole("button", { name: "Next thread" }));
  await screen.findByText("0x2222…2222");
  expect(screen.getByRole("button", { name: "Network: Tempo" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Use this wallet" })).toBeNull();
  expect(sdk.switchChain).toHaveBeenCalledTimes(1);
  expect(sdk.calls).toEqual([]);
});
