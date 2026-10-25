import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { api } from "../api";

import type { Wallets } from "./types";
import { WalletSourceControls, useWalletRuntime } from "./WalletRuntime";
const hexMessage = (text: string) => `0x${[...new TextEncoder().encode(text)].map(byte => byte.toString(16).padStart(2, "0")).join("")}`;

/** A wallet link proves ownership only. Spending requires a separate authorization. */
export function WalletConnect({ person, spendingAvailable = false, disabled = false, onEmbeddedPrompt }: { person: string; spendingAvailable?: boolean; disabled?: boolean; onEmbeddedPrompt?: () => (() => void) }) {
  const client = useQueryClient();
  const walletRuntime = useWalletRuntime();
  const key = ["wallet-links", person];
  const wallets = useQuery({ queryKey: key, queryFn: () => api.get<Wallets>("/api/v1/wallets"), retry: false });
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const [error, setError] = useState<string | null>(null);
  async function connect() {
    const snapshot = walletRuntime.capture();
    const provider = snapshot?.provider;
    if (busy || disabled || !wallets.data?.available) return;
    if (!provider) { setError(walletRuntime.source === "embedded" ? "Choose and activate an embedded account before connecting it." : "Open this page in a browser with a compatible EVM wallet."); return; }
    setBusy(true); setError(null);
    let finishPrompt: (() => void) | undefined;
    try {
      const accounts = await provider.request({ method: "eth_requestAccounts" });
      const chain = await provider.request({ method: "eth_chainId" });
      if (!Array.isArray(accounts) || typeof accounts[0] !== "string" || typeof chain !== "string" || !/^0x[0-9a-f]+$/i.test(chain)) throw new Error("Wallet returned an unsupported account or network.");
      const chainId = Number.parseInt(chain.slice(2), 16);
      if (!Number.isSafeInteger(chainId) || chainId <= 0) throw new Error("Wallet returned an unsupported chain ID.");
      const challenge = await api.post<{ id: string; message: string; expires_at: number }>("/api/v1/wallets/challenges", { address: accounts[0], chain_id: chainId });
      if (!mounted.current || !snapshot?.isCurrent()) throw new Error("Wallet selection changed. Connect the selected wallet again.");
      if (walletRuntime.source === "embedded") finishPrompt = onEmbeddedPrompt?.();
      const signature = await provider.request({ method: "personal_sign", params: [hexMessage(challenge.message), accounts[0]] });
      if (typeof signature !== "string") throw new Error("Wallet did not return a signature.");
      if (!mounted.current || !snapshot?.isCurrent()) throw new Error("Wallet selection changed. Connect the selected wallet again.");
      await api.post("/api/v1/wallets/links", { challenge_id: challenge.id, signature });
      await client.invalidateQueries({ queryKey: key });
    } catch (cause) { setError(cause instanceof Error ? cause.message : "Could not link this wallet."); }
    finally { finishPrompt?.(); if (mounted.current) setBusy(false); }
  }
  async function unlink(id: string) {
    if (busy) return;
    setBusy(true); setError(null);
    try { await api.del(`/api/v1/wallets/${encodeURIComponent(id)}`); await client.invalidateQueries({ queryKey: key }); }
    catch (cause) { setError(cause instanceof Error ? cause.message : "Could not unlink this wallet."); }
    finally { setBusy(false); }
  }
  return <div className="wallet-connection">
    {wallets.data?.wallets.map(wallet => <span key={wallet.id} className="small">
      <span title={`${wallet.address} · chain ${wallet.chain_id}`}>{wallet.address.slice(0, 6)}…{wallet.address.slice(-4)}</span>{" "}
      <button type="button" className="quiet small" disabled={busy || disabled} onClick={() => void unlink(wallet.id)}>Unlink wallet</button>
    </span>)}
    {wallets.data?.available && <WalletSourceControls />}
    {wallets.data?.available && <button type="button" className="secondary small" disabled={busy || disabled} onClick={() => void connect()}>{busy ? "Connecting…" : "Connect wallet"}</button>}
    <span className="small dim" title="Ownership links do not authorize payments. Every purchase needs separate approval.">{spendingAvailable ? "Per-purchase approval" : "Spending unavailable"}</span>
    {error && <span role="alert" className="small">{error}</span>}
  </div>;
}
