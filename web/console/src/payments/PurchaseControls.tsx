import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { api } from "../api";
import { Dialog } from "../components/Dialog";
import { consentSnapshot, invokePurchaseWallet } from "./handoff";
import { PurchaseCard } from "./PurchaseCard";
import { acknowledgeTransfer, knownTransfer, rememberTransfer, requireTransferStorage, transferAcknowledged } from "./recovery";
import { WalletConnect } from "./WalletConnect";
import { useWalletRuntime } from "./WalletRuntime";
import type { PaymentServices, Purchase, Wallets } from "./types";
import "./styles.css";

export function PurchaseControls(props: { person: string; thread: string; canPurchase?: boolean }) {
  return <PurchaseSession key={`${props.person}:${props.thread}`} {...props} />;
}

function PurchaseSession({ person, thread, canPurchase = true }: { person: string; thread: string; canPurchase?: boolean }) {
  const client = useQueryClient();
  const walletRuntime = useWalletRuntime();
  const [open, setOpen] = useState(false);
  const [serviceId, setServiceId] = useState("");
  const [walletId, setWalletId] = useState("");
  const [argumentsText, setArgumentsText] = useState("{}");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [embeddedPrompt, setEmbeddedPrompt] = useState(false);
  const visible = useRef(open);
  visible.current = open;
  const pending = useRef(false);
  const mounted = useRef(true);
  const creation = useRef<{ fingerprint: string; id: string } | null>(null);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const services = useQuery({ queryKey: ["payment-services", person], queryFn: () => api.get<PaymentServices>("/api/v1/payment-services"), retry: false });
  const wallets = useQuery({ queryKey: ["wallet-links", person], queryFn: () => api.get<Wallets>("/api/v1/wallets"), retry: false });
  const key = ["purchases", person, thread];
  const purchases = useQuery({ queryKey: key, queryFn: () => api.get<{ purchases: Purchase[] }>(`/api/v1/threads/${encodeURIComponent(thread)}/purchases`), enabled: open && canPurchase, retry: false,
    refetchInterval: query => query.state.data?.purchases.some(p => p.state === "preparing" || p.state === "submitted") ? 3000 : false });
  useEffect(() => {
    for (const purchase of purchases.data?.purchases ?? []) acknowledgeTransfer(person, thread, purchase);
  }, [person, thread, purchases.data]);
  const available = !!services.data?.available && !!services.data.services.length && canPurchase;
  const selectedService = services.data?.services.find(s => s.id === serviceId) ?? services.data?.services[0];
  const selectedWallet = wallets.data?.wallets.find(w => w.id === walletId) ?? wallets.data?.wallets[0];
  function remember(purchase: Purchase) {
    if (!purchase || typeof purchase.id !== "string") return;
    acknowledgeTransfer(person, thread, purchase);
    client.setQueryData<{ purchases: Purchase[] }>(key, old => ({ purchases: [purchase, ...(old?.purchases ?? []).filter(p => p.id !== purchase.id)] }));
  }
  async function run(action: () => Promise<void>) {
    if (pending.current || !canPurchase) return;
    pending.current = true; setBusy(true); setError(null);
    try { await action(); }
    catch (cause) { if (mounted.current) setError(cause instanceof Error ? cause.message : "Payment request failed. Refresh purchase status."); }
    finally {
      await client.invalidateQueries({ queryKey: key });
      pending.current = false;
      if (mounted.current) setBusy(false);
    }
  }
  async function createQuote() {
    await run(async () => {
      if (!available || !selectedService || !selectedWallet) throw new Error("Choose an available service and linked wallet.");
      let args: unknown;
      try { args = JSON.parse(argumentsText); } catch { throw new Error("Tool arguments must be a JSON object."); }
      if (!args || typeof args !== "object" || Array.isArray(args)) throw new Error("Tool arguments must be a JSON object.");
      const fingerprint = JSON.stringify([selectedService.id, selectedWallet.id, args]);
      if (creation.current?.fingerprint !== fingerprint) creation.current = { fingerprint, id: crypto.randomUUID() };
      const purchase = await api.post<Purchase>(`/api/v1/threads/${encodeURIComponent(thread)}/purchases`, {
        id: creation.current.id, service_id: selectedService.id, wallet_id: selectedWallet.id, arguments: args,
      });
      remember(purchase);
      if (purchase.state !== "preparing") creation.current = null;
    });
  }
  function beginEmbeddedPrompt() {
    const restore = visible.current;
    // Native modal dialogs cover the embedded wallet's body-portal UI.
    flushSync(() => { setEmbeddedPrompt(true); setOpen(false); });
    return () => { if (mounted.current) { setEmbeddedPrompt(false); if (restore) setOpen(true); } };
  }
  async function pay(purchase: Purchase) {
    await run(async () => {
      if (purchase.state !== "quoted" || !purchase.quote) throw new Error("Only a fresh quoted purchase can request wallet approval.");
      const wallet = walletRuntime.capture();
      const provider = wallet?.provider;
      if (!provider) throw new Error("Open this page in a browser with a compatible EVM wallet.");
      const consent = consentSnapshot(purchase);
      let finishPrompt: (() => void) | undefined;
      try {
        const approved = await api.post<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchase.id)}/approve`);
        remember(approved);
        if (!mounted.current || !wallet?.isCurrent()) throw new Error("The payment view or wallet selection changed before its wallet action. Refresh purchase status before continuing.");
        if (approved.signing?.broadcasts) requireTransferStorage();
        if (walletRuntime.source === "embedded") finishPrompt = beginEmbeddedPrompt();
        const proof = await invokePurchaseWallet(approved, consent, provider, () => mounted.current && !!wallet?.isCurrent());
        let recoveryFailure: string | null = null;
        if (typeof proof.transaction_hash === "string") {
          try { rememberTransfer(person, thread, purchase.id, { transaction_hash: proof.transaction_hash }); }
          catch { recoveryFailure = `Known transfer ${proof.transaction_hash} could not be saved in this browser. Keep this reference for recovery.`; }
        }
        // A storage failure must never block authoritative accounting of an
        // already broadcast transfer. Preserve its public reference in errors
        // if neither storage nor the broker can acknowledge it.
        let submitted: Purchase;
        try { submitted = await api.post<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchase.id)}/submit`, { proof }); }
        catch (cause) {
          if (recoveryFailure) throw new Error(`${cause instanceof Error ? cause.message : "Payment submission failed."} ${recoveryFailure}`);
          throw cause;
        }
        remember(submitted);
        if (recoveryFailure && !transferAcknowledged(submitted)) throw new Error(recoveryFailure);
      } catch (cause) {
        // Accounting belongs to the purchase, even after this view unmounts.
        // Only the broker decides whether cancellation releases unsubmitted
        // exposure or preserves a potentially broadcast payment as uncertain.
        try { remember(await api.post<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchase.id)}/cancel`)); }
        catch { /* Refresh below retains the broker's durable submission state. */ }
        throw cause;
      } finally { finishPrompt?.(); }
    });
  }
  async function recover(purchase: Purchase) {
    await run(async () => {
      const proof = knownTransfer(person, thread, purchase.id);
      if (purchase.protocol !== "mpp" || !proof || transferAcknowledged(purchase)) throw new Error("No pending transfer reference is available. Refresh purchase status.");
      // Reconcile only the known public transfer, with its original purchase ID.
      // This path never invokes the wallet or creates another approval.
      remember(await api.post<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchase.id)}/submit`, { proof }));
    });
  }
  async function finishPaidAccess(purchase: Purchase) {
    await run(async () => {
      if (purchase.mode !== "retail" || purchase.receipt == null || !["submitted", "uncertain"].includes(purchase.state)) throw new Error("Refresh this purchase to check its recorded access status.");
      // The broker alone may claim an already paid, unstarted fulfillment.
      // This neither requests a wallet action nor submits another payment.
      remember(await api.post<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchase.id)}/submit`, { proof: {} }));
    });
  }
  async function cancel(purchase: Purchase) {
    await run(async () => { remember(await api.post<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchase.id)}/cancel`)); });
  }
  return <div className="purchase-controls">
    <WalletConnect person={person} spendingAvailable={available} canPurchase={canPurchase} onOpenPayments={canPurchase ? () => setOpen(true) : undefined} disabled={busy || embeddedPrompt} onEmbeddedPrompt={beginEmbeddedPrompt}
      activity={canPurchase ? <button type="button" className="wallet-activity" aria-label="Payments" disabled={embeddedPrompt} onClick={() => setOpen(true)}>View activity <span aria-hidden="true">↗</span></button> : undefined} />
    <Dialog open={open} onClose={() => setOpen(false)} title="Payments" wide>
      <p>Review one purchase, then approve its exact terms in your wallet. Wallet ownership alone never pays.</p>
      {available ? <form className="purchase-form" onSubmit={event => { event.preventDefault(); void createQuote(); }}>
        <label>Paid service<select aria-label="Paid service" value={selectedService?.id ?? ""} disabled={busy} onChange={event => setServiceId(event.target.value)}>
          {(["direct", "retail"] as const).map(mode => <optgroup key={mode} label={mode === "direct" ? "Pay vendor directly" : "Hearth MCP access"}>
            {services.data?.services.filter(service => service.mode === mode).map(service => <option key={service.id} value={service.id}>{service.name} · {service.protocol.toUpperCase()}</option>)}
          </optgroup>)}
        </select></label>
        <label>Payer wallet<select aria-label="Payer wallet" value={selectedWallet?.id ?? ""} disabled={busy} onChange={event => setWalletId(event.target.value)}>
          {!wallets.data?.wallets.length && <option value="">Link a wallet first</option>}
          {wallets.data?.wallets.map(wallet => <option key={wallet.id} value={wallet.id}>{wallet.address} · chain {wallet.chain_id}</option>)}
        </select></label>
        <label className="purchase-arguments">Tool arguments (JSON)<textarea aria-label="Tool arguments (JSON)" value={argumentsText} disabled={busy} rows={3} onChange={event => setArgumentsText(event.target.value)} /></label>
        <button type="submit" disabled={busy || !selectedWallet}>Get quote</button>
      </form> : <p className="small dim">{services.isPending ? "Loading paid services…" : "No paid services are configured for this workspace."}</p>}
      {busy && <p role="status">Completing payment step…</p>}
      {(error || services.error || purchases.error) && <p role="alert">{error ?? services.error?.message ?? purchases.error?.message}</p>}
      <div className="purchase-history-head"><h3>Purchase history</h3><button type="button" className="quiet small" disabled={busy || purchases.isFetching} onClick={() => void purchases.refetch()}>Refresh status</button></div>
      <div className="purchase-history">
        {purchases.data?.purchases.map(purchase => <PurchaseCard key={purchase.id} purchase={purchase} busy={busy} onPay={p => void pay(p)} onCancel={p => void cancel(p)}
          transfer={purchase.protocol === "mpp" && !transferAcknowledged(purchase) ? knownTransfer(person, thread, purchase.id)?.transaction_hash ?? null : null} onRecover={p => void recover(p)} onFinish={p => void finishPaidAccess(p)} />)}
        {purchases.data && !purchases.data.purchases.length && <p className="small dim">No purchases in this conversation.</p>}
      </div>
    </Dialog>
  </div>;
}
