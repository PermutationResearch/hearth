import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../api";

interface WalletProvider {
  request(input: { method: string; params?: unknown[] }): Promise<unknown>;
}
declare global { interface Window { ethereum?: WalletProvider } }

interface LinkedWallet { id: string; address: string; chain_id: number }
interface Wallets { available: boolean; wallets: LinkedWallet[] }
const hexMessage = (text: string) => `0x${[...new TextEncoder().encode(text)].map(byte => byte.toString(16).padStart(2, "0")).join("")}`;

/** A wallet link proves ownership only. Spending requires a separate authorization. */
export function WalletConnect({ person }: { person: string }) {
  const client = useQueryClient();
  const key = ["wallet-links", person];
  const wallets = useQuery({ queryKey: key, queryFn: () => api.get<Wallets>("/api/v1/wallets"), retry: false });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  async function connect() {
    const provider = window.ethereum;
    if (busy || !wallets.data?.available) return;
    if (!provider) { setError("Open this page in a browser with a compatible EVM wallet."); return; }
    setBusy(true); setError(null);
    try {
      const accounts = await provider.request({ method: "eth_requestAccounts" });
      const chain = await provider.request({ method: "eth_chainId" });
      if (!Array.isArray(accounts) || typeof accounts[0] !== "string" || typeof chain !== "string" || !/^0x[0-9a-f]+$/i.test(chain)) throw new Error("Wallet returned an unsupported account or network.");
      const chainId = Number.parseInt(chain.slice(2), 16);
      if (!Number.isSafeInteger(chainId) || chainId <= 0) throw new Error("Wallet returned an unsupported chain ID.");
      const challenge = await api.post<{ id: string; message: string; expires_at: number }>("/api/v1/wallets/challenges", { address: accounts[0], chain_id: chainId });
      const signature = await provider.request({ method: "personal_sign", params: [hexMessage(challenge.message), accounts[0]] });
      if (typeof signature !== "string") throw new Error("Wallet did not return a signature.");
      await api.post("/api/v1/wallets/links", { challenge_id: challenge.id, signature });
      await client.invalidateQueries({ queryKey: key });
    } catch (cause) { setError(cause instanceof Error ? cause.message : "Could not link this wallet."); }
    finally { setBusy(false); }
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
      <button type="button" className="quiet small" disabled={busy} onClick={() => void unlink(wallet.id)}>Unlink wallet</button>
    </span>)}
    {wallets.data?.available && <button type="button" className="secondary small" disabled={busy} onClick={() => void connect()}>{busy ? "Connecting…" : "Connect wallet"}</button>}
    <span className="small dim" title="Ownership links do not authorize payments. Spending is not yet configured.">Spending unavailable</span>
    {error && <span role="alert" className="small">{error}</span>}
  </div>;
}
