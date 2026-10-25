import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

// Token reads are an external, readonly seam, separate from ownership/payment assertions.
vi.mock("../src/payments/wallet-balance", async importOriginal => ({
  ...await importOriginal<typeof import("../src/payments/wallet-balance")>(),
  readWalletBalance: vi.fn(async () => ({ amount: "0.00", symbol: "USDC" })),
}));
import { PurchaseControls } from "../src/payments/PurchaseControls";

const address = "0x1111111111111111111111111111111111111111";
const asset = "0x2222222222222222222222222222222222222222";
const recipient = "0x3333333333333333333333333333333333333333";
const signature = `0x${"ab".repeat(65)}`;
const transaction = `0x${"cd".repeat(32)}`;
const transferTypes = [
  { name: "from", type: "address" }, { name: "to", type: "address" }, { name: "value", type: "uint256" },
  { name: "validAfter", type: "uint256" }, { name: "validBefore", type: "uint256" }, { name: "nonce", type: "bytes32" },
];
function freshPurchase(protocol: "x402" | "mpp" = "x402", mode: "direct" | "retail" = "retail") {
  return {
    id: "00000000-0000-4000-8000-000000000001", thread_id: "thread-1", service_id: "research", service_name: "Research data",
    mode, protocol, wallet_id: "wallet-1", wallet_address: address, chain_id: 8453, state: "quoted" as string,
    quote: { protocol, requestDigest: "a".repeat(64), offerDigest: "b".repeat(64), network: "eip155:8453", asset, recipient, amount: "15000", expiresAt: Math.floor(Date.now() / 1000) + 300 },
    retail: { wholesale_amount: "10000", retail_amount: "15000", margin_amount: "5000" }, signing: null as unknown, result: null as unknown, receipt: null as unknown, error: null as string | null,
  };
}
function signing(purchase: ReturnType<typeof freshPurchase>) {
  if (purchase.protocol === "mpp") return { method: "eth_sendTransaction", broadcasts: true, params: [{ from: address, to: asset, chainId: "0x2105", value: "0x0", data: `0x95777d59${recipient.slice(2).padStart(64, "0")}${BigInt(purchase.quote.amount).toString(16).padStart(64, "0")}${"ab".repeat(32)}` }] };
  return { method: "eth_signTypedData_v4", broadcasts: false, params: [address, JSON.stringify({
    domain: { name: "USD Coin", version: "2", chainId: purchase.chain_id, verifyingContract: asset }, types: { TransferWithAuthorization: transferTypes }, primaryType: "TransferWithAuthorization",
    message: { from: address, to: recipient, value: purchase.quote.amount, validAfter: "0", validBefore: String(purchase.quote.expiresAt), nonce: `0x${"ab".repeat(32)}` },
  })] };
}
let record: ReturnType<typeof freshPurchase>;
let calls: { path: string; body: unknown }[];
let walletCalls: string[];
let actualAccount: string;
let actualChain: string;
let changeApprovedTerms: boolean;
let replaceSigning: unknown;
let holdSignature: Promise<string> | null;
let holdBroadcast: Promise<string> | null;
let approvalState: string | null;
let rejectBroadcast: boolean;
let omitSigning: boolean;
let preparing: boolean;
let created: boolean;
let rejectCreateOnce: boolean;
let rejectSubmission: boolean;
function show(person = "alice", thread = "thread-1") {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(<QueryClientProvider client={client}><PurchaseControls person={person} thread={thread} /></QueryClientProvider>);
}
async function open() {
  await userEvent.click(await screen.findByRole("button", { name: "Payments" }));
  return screen.findByRole("dialog", { name: "Payments" });
}
async function quote() {
  const view = show(); await open();
  await userEvent.click(await screen.findByRole("button", { name: "Get quote" }));
  await screen.findByRole("button", { name: "Approve and pay" });
  return view;
}
beforeEach(() => {
  record = freshPurchase(); calls = []; walletCalls = []; actualAccount = address; actualChain = "0x2105";
  changeApprovedTerms = false; replaceSigning = undefined; holdSignature = null; holdBroadcast = null; approvalState = null; rejectBroadcast = false;
  omitSigning = false; preparing = false; created = false; rejectCreateOnce = false; rejectSubmission = false;
  localStorage.clear();
  window.ethereum = { request: async ({ method }) => {
    walletCalls.push(method);
    if (method === "eth_accounts") return [actualAccount];
    if (method === "eth_chainId") return actualChain;
    if (method === "eth_signTypedData_v4") return holdSignature ?? signature;
    if (method === "eth_sendTransaction") { if (rejectBroadcast) throw new Error("User declined"); return holdBroadcast ?? transaction; }
    throw new Error(`Unexpected wallet action: ${method}`);
  } };
  vi.stubGlobal("fetch", async (path: string, init: RequestInit) => {
    const body = init.body ? JSON.parse(String(init.body)) : undefined;
    calls.push({ path, body });
    let value: unknown;
    if (path === "/api/v1/csrf") value = { csrf: "test" };
    else if (path === "/api/v1/wallets") value = { available: true, wallets: [{ id: "wallet-1", address, chain_id: 8453 }] };
    else if (path === "/api/v1/payment-services") value = { available: true, services: [{ id: "research", name: "Research data", mode: "retail", protocol: record.protocol, network: "eip155:8453", asset, recipient, max_amount: "20000" }] };
    else if (path === "/api/v1/threads/thread-1/purchases" && init.method === "POST") {
      if (rejectCreateOnce) { rejectCreateOnce = false; return new Response(JSON.stringify({ error: "Temporary quote failure" }), { status: 503 }); }
      record.id = body.id; created = true; if (preparing) record.state = "preparing"; value = preparing ? { ...record, quote: null } : record;
    }
    else if (/^\/api\/v1\/threads\/[^/]+\/purchases$/.test(path)) value = { purchases: created || record.state !== "quoted" ? [preparing ? { ...record, quote: null } : record] : [] };
    else if (path.endsWith("/approve")) {
      if (changeApprovedTerms) record.quote.amount = "19000";
      record.state = approvalState ?? (record.protocol === "mpp" ? "submitted" : "approved");
      record.signing = omitSigning ? null : replaceSigning ?? signing(record); value = record;
    } else if (path.endsWith("/submit")) { if (rejectSubmission) throw new TypeError("Failed to fetch"); record.state = "completed"; record.signing = null; record.result = "Vendor result"; record.receipt = { reference: transaction }; value = record; }
    else if (path.endsWith("/cancel")) { record.state = record.protocol === "mpp" && record.state === "submitted" ? "uncertain" : "cancelled"; record.signing = null; value = record; }
    else return new Response(JSON.stringify({ error: "Unexpected API request" }), { status: 404 });
    return new Response(JSON.stringify(value));
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); localStorage.clear(); delete window.ethereum; });

it("quotes exact retail terms and signs only after explicit approval, then restores its receipt", async () => {
  await quote();
  expect(walletCalls).toEqual([]);
  expect(screen.getByText("15000 atomic units")).toBeTruthy();
  expect(screen.getByText("5000 atomic units")).toBeTruthy();
  expect(screen.getByText(/Network fees are excluded/)).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText("Vendor result");
  expect(walletCalls).toEqual(["eth_accounts", "eth_chainId", "eth_signTypedData_v4"]);
  expect(calls.find(call => call.path.endsWith("/submit"))?.body).toEqual({ proof: { signature } });
  expect(screen.getByText("Completed")).toBeTruthy();
  await userEvent.click(screen.getByRole("button", { name: "Close" }));
  await open();
  expect(screen.getByText("Vendor result")).toBeTruthy();
  expect(walletCalls.filter(method => method.startsWith("eth_sign"))).toHaveLength(1);
});

it.each(["account", "chain"])("refuses the wallet action after the connected %s changes", async mismatch => {
  await quote();
  if (mismatch === "account") actualAccount = recipient; else actualChain = "0x1";
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText(mismatch === "account" ? /Connected wallet account differs/ : /Connected wallet network differs/);
  expect(walletCalls.some(method => method === "eth_signTypedData_v4" || method === "eth_sendTransaction")).toBe(false);
  expect(calls.some(call => call.path.endsWith("/submit"))).toBe(false);
});

it("refuses changed approval terms even when the new signing request matches them", async () => {
  await quote(); changeApprovedTerms = true;
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText(/Approved purchase terms changed/);
  expect(walletCalls).toEqual([]);
  expect(calls.some(call => call.path.endsWith("/submit"))).toBe(false);
});

it("refuses a signing amount that differs from the approved quote", async () => {
  await quote();
  const wrong = structuredClone(record); wrong.quote.amount = "19000"; replaceSigning = signing(wrong);
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText(/Wallet instruction differs/);
  expect(walletCalls).toEqual([]);
});

it("never forwards an unsupported wallet RPC method", async () => {
  await quote(); replaceSigning = { method: "eth_sendRawTransaction", broadcasts: true, params: [signature] };
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText(/Unsupported wallet payment action/);
  expect(walletCalls).toEqual([]);
});

it("owns an in-flight approval and does not submit or sign a second time", async () => {
  let release!: (value: string) => void;
  holdSignature = new Promise(resolve => { release = resolve; });
  await quote();
  const button = screen.getByRole("button", { name: "Approve and pay" });
  await userEvent.dblClick(button);
  await waitFor(() => expect(walletCalls).toContain("eth_signTypedData_v4"));
  expect(calls.filter(call => call.path.endsWith("/approve"))).toHaveLength(1);
  release(signature);
  await screen.findByText("Vendor result");
  expect(walletCalls.filter(method => method === "eth_signTypedData_v4")).toHaveLength(1);
  expect(calls.filter(call => call.path.endsWith("/submit"))).toHaveLength(1);
});

it("hands off one MPP transfer and sends only its transaction hash as proof", async () => {
  record = freshPurchase("mpp"); await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText("Vendor result");
  expect(walletCalls).toEqual(["eth_accounts", "eth_chainId", "eth_sendTransaction"]);
  expect(calls.find(call => call.path.endsWith("/submit"))?.body).toEqual({ proof: { transaction_hash: transaction } });
});

it("keeps an armed MPP failure uncertain and never offers another payment action", async () => {
  record = freshPurchase("mpp"); rejectBroadcast = true; await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText("User declined");
  await screen.findByText("Payment uncertain");
  expect(calls.some(call => call.path.endsWith("/cancel"))).toBe(true);
  expect(screen.queryByRole("button", { name: "Approve and pay" })).toBeNull();
  expect(calls.some(call => call.path.endsWith("/submit"))).toBe(false);
});

it("does not resume a restored submitted purchase by invoking the wallet", async () => {
  record.state = "submitted"; record.signing = signing(record);
  show(); const dialog = await open();
  await within(dialog).findByText("Submitted");
  expect(within(dialog).queryByRole("button", { name: "Approve and pay" })).toBeNull();
  expect(walletCalls).toEqual([]);
});


it("does not sign when a repeated MPP approval returns no fresh handoff", async () => {
  record = freshPurchase("mpp"); await quote(); omitSigning = true;
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText(/no fresh wallet instruction/);
  expect(walletCalls).toEqual([]);
  expect(calls.some(call => call.path.endsWith("/submit"))).toBe(false);
});

it("renders an in-progress quote without payment controls or a wallet action", async () => {
  preparing = true; show(); await open();
  await userEvent.click(await screen.findByRole("button", { name: "Get quote" }));
  await screen.findByText("Preparing quote");
  expect(screen.queryByRole("button", { name: "Approve and pay" })).toBeNull();
  expect(walletCalls).toEqual([]);
});

it("reuses its purchase identity after a quote request transport failure", async () => {
  rejectCreateOnce = true; show(); await open();
  await userEvent.click(await screen.findByRole("button", { name: "Get quote" }));
  await screen.findByText("Temporary quote failure");
  await userEvent.click(screen.getByRole("button", { name: "Get quote" }));
  await screen.findByRole("button", { name: "Approve and pay" });
  const attempts = calls.filter(call => call.path === "/api/v1/threads/thread-1/purchases" && call.body);
  expect(attempts).toHaveLength(2);
  expect(attempts[0].body).toEqual(attempts[1].body);
  expect(walletCalls).toEqual([]);
});

it("keeps restored purchase data isolated when the signed-in person changes", async () => {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const view = (person: string) => <QueryClientProvider client={client}><PurchaseControls person={person} thread="thread-1" /></QueryClientProvider>;
  record.state = "completed"; record.result = "Alice private result";
  const { rerender } = render(view("alice")); await open();
  await screen.findByText("Alice private result");
  record = freshPurchase(); record.state = "completed"; record.result = "Bob private result";
  rerender(view("bob")); await open();
  await screen.findByText("Bob private result");
  expect(screen.queryByText("Alice private result")).toBeNull();
  expect(walletCalls).toEqual([]);
});


it("submits a known MPP broadcast after its view unmounts", async () => {
  record = freshPurchase("mpp");
  let release!: (value: string) => void;
  holdBroadcast = new Promise(resolve => { release = resolve; });
  const view = await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await waitFor(() => expect(walletCalls).toContain("eth_sendTransaction"));
  view.unmount(); release(transaction);
  await waitFor(() => expect(calls.find(call => call.path.endsWith("/submit"))?.body).toEqual({ proof: { transaction_hash: transaction } }));
  expect(calls.filter(call => call.path.endsWith("/submit"))).toHaveLength(1);
  expect(walletCalls.filter(method => method === "eth_sendTransaction")).toHaveLength(1);
});

it("stops a signature-only purchase when its view unmounts", async () => {
  let release!: (value: string) => void;
  holdSignature = new Promise(resolve => { release = resolve; });
  const view = await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await waitFor(() => expect(walletCalls).toContain("eth_signTypedData_v4"));
  view.unmount(); release(signature);
  await waitFor(() => expect(calls.some(call => call.path.endsWith("/cancel"))).toBe(true));
  expect(calls.some(call => call.path.endsWith("/submit"))).toBe(false);
});

it.each([["mpp", "approved"], ["x402", "submitted"]] as const)("refuses the %s wallet action in broker state %s", async (protocol, state) => {
  record = freshPurchase(protocol); approvalState = state; await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText(protocol === "mpp" ? /transfer has not been durably armed/ : /signature has not been approved/);
  expect(walletCalls).toEqual([]);
  expect(calls.some(call => call.path.endsWith("/submit"))).toBe(false);
});


it("recovers the same known MPP transfer after repeated submit transport failure and remount", async () => {
  record = freshPurchase("mpp"); rejectSubmission = true;
  const first = await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText("Failed to fetch"); await screen.findByText("Payment uncertain");
  const originalSubmit = calls.find(call => call.path.endsWith("/submit"));
  expect(originalSubmit?.body).toEqual({ proof: { transaction_hash: transaction } });
  first.unmount(); delete window.ethereum;
  record.quote.expiresAt = 0; // An already broadcast transfer still needs accounting.
  const second = show(); await open();
  await userEvent.click(await screen.findByRole("button", { name: "Recover payment" }));
  await screen.findByText("Failed to fetch");
  second.unmount();
  const third = show(); await open(); rejectSubmission = false;
  await userEvent.click(await screen.findByRole("button", { name: "Recover payment" }));
  await screen.findByText("Vendor result");
  const submissions = calls.filter(call => call.path.endsWith("/submit"));
  expect(submissions).toHaveLength(3);
  expect(submissions.every(call => call.path === originalSubmit?.path && JSON.stringify(call.body) === JSON.stringify(originalSubmit.body))).toBe(true);
  expect(walletCalls.filter(method => method === "eth_sendTransaction")).toHaveLength(1);
  expect(screen.queryByRole("button", { name: "Recover payment" })).toBeNull();
  third.unmount(); show(); await open();
  await screen.findByText("Vendor result");
  expect(screen.queryByRole("button", { name: "Recover payment" })).toBeNull();
});

it.each([["bob", "thread-1"], ["alice", "thread-2"]])("keeps a known MPP transfer out of %s's %s recovery actions", async (person, thread) => {
  record = freshPurchase("mpp"); rejectSubmission = true;
  const original = await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText("Failed to fetch"); await screen.findByText("Payment uncertain");
  original.unmount();
  const other = show(person, thread); await open();
  await screen.findByText("Payment uncertain");
  expect(screen.queryByRole("button", { name: "Recover payment" })).toBeNull();
  other.unmount(); show(); await open();
  await screen.findByRole("button", { name: "Recover payment" });
  expect(calls.filter(call => call.path.endsWith("/submit"))).toHaveLength(1);
  expect(walletCalls.filter(method => method === "eth_sendTransaction")).toHaveLength(1);
});

it("never persists or recovers an x402 authorization signature", async () => {
  rejectSubmission = true;
  const original = await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText("Failed to fetch"); await screen.findByText("Cancelled");
  expect(Array.from({ length: localStorage.length }, (_, i) => localStorage.getItem(localStorage.key(i)!)).join("\n")).not.toContain(signature);
  original.unmount(); delete window.ethereum; show(); await open();
  expect(screen.queryByRole("button", { name: "Recover payment" })).toBeNull();
});

it("does not open a broadcasting wallet action when recovery storage is unavailable", async () => {
  record = freshPurchase("mpp"); await quote();
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("Storage disabled"); });
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText(/browser cannot save payment recovery data/);
  expect(walletCalls).toEqual([]);
  expect(calls.some(call => call.path.endsWith("/submit"))).toBe(false);
});

it("still submits a known broadcast when browser storage becomes unavailable after the wallet action", async () => {
  record = freshPurchase("mpp");
  const provider = window.ethereum!;
  window.ethereum = { request: async input => {
    const result = await provider.request(input);
    if (input.method === "eth_sendTransaction") vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("Storage disabled"); });
    return result;
  } };
  await quote();
  await userEvent.click(screen.getByRole("button", { name: "Approve and pay" }));
  await screen.findByText("Vendor result");
  expect(calls.find(call => call.path.endsWith("/submit"))?.body).toEqual({ proof: { transaction_hash: transaction } });
  expect(walletCalls.filter(method => method === "eth_sendTransaction")).toHaveLength(1);
});


it.each([["x402", "submitted"], ["mpp", "uncertain"]] as const)("finishes restored paid access for %s in state %s without another wallet action", async (protocol, state) => {
  record = freshPurchase(protocol); record.state = state; record.receipt = { reference: transaction };
  record.quote.expiresAt = 0; // Access is already paid; this is not another approval.
  delete window.ethereum; show(); await open();
  await userEvent.click(await screen.findByRole("button", { name: "Finish paid access" }));
  await screen.findByText("Vendor result"); await screen.findByText("Completed");
  expect(calls.filter(call => call.path.endsWith("/submit"))).toEqual([
    { path: `/api/v1/purchases/${record.id}/submit`, body: { proof: {} } },
  ]);
  expect(calls.some(call => call.path.endsWith("/approve"))).toBe(false);
  expect(calls.some(call => call.path === "/api/v1/threads/thread-1/purchases" && call.body)).toBe(false);
  expect(walletCalls).toEqual([]);
});

it.each(["retail", "direct"] as const)("does not offer paid-access completion for an ineligible %s purchase", async mode => {
  record = freshPurchase("x402", mode); record.state = "uncertain";
  record.receipt = mode === "direct" ? { reference: transaction } : null;
  show(); await open(); await screen.findByText(mode === "direct" ? "Tool outcome uncertain" : "Payment uncertain");
  expect(screen.queryByRole("button", { name: "Finish paid access" })).toBeNull();
  expect(walletCalls).toEqual([]);
});

it("opens paid tools from the ready wallet without requesting a quote or wallet action", async () => {
  show();
  await userEvent.click(await screen.findByRole("button", { name: "Browse paid tools" }));
  await screen.findByRole("dialog", { name: "Payments" });
  expect(walletCalls).toEqual([]);
  expect(calls.some(call => call.path.endsWith("/approve") || call.path.endsWith("/submit"))).toBe(false);
  expect(created).toBe(false);
});
