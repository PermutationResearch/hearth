import { useEffect, useRef, useState, type ReactNode } from "react";
import { ArrowUpRight, Check, ChevronDown, Copy, RefreshCw, Settings2, ShieldCheck, Wallet } from "lucide-react";
import { WALLET_NETWORKS, useWalletRuntime } from "./WalletRuntime";
import { useWalletBalance } from "./useWalletBalance";
import { WalletSettings } from "./WalletSettings";
import type { LinkedWallet } from "./types";

interface Props {
  available: boolean; loading: boolean; linkedWallets: LinkedWallet[];
  spendingAvailable: boolean; canPurchase: boolean; busy: boolean; error: string | null;
  onConnect: () => void; onUnlink: (id: string) => void; activity?: ReactNode; onOpenPayments?: () => void;
}
const shortAddress = (address: string) => `${address.slice(0, 6)}…${address.slice(-4)}`;

export function WalletOverview({ available, loading, linkedWallets, spendingAvailable, canPurchase, busy, error, onConnect, onUnlink, activity, onOpenPayments }: Props) {
  const wallet = useWalletRuntime();
  const session = wallet.embedded;
  const [settings, setSettings] = useState(false);
  const manageButton = useRef<HTMLButtonElement>(null);
  const networkButton = useRef<HTMLButtonElement>(null);
  const focusOrigin = useRef<"manage" | "network">("manage");
  function openSettings(origin: "manage" | "network") { focusOrigin.current = origin; setSettings(true); }
  const returnFocus = useRef(false);
  function closeSettings() { returnFocus.current = true; setSettings(false); }
  useEffect(() => {
    if (!settings && returnFocus.current) { returnFocus.current = false; (focusOrigin.current === "network" ? networkButton.current ?? manageButton.current : manageButton.current)?.focus(); }
  }, [settings]);
  const initialActive = session?.activeAddress && session.addresses.includes(session.activeAddress) ? session : null;
  const [chain, setChain] = useState<number>(() => initialActive?.activeChainId ?? 8453);
  const [chosenAddress, setAddress] = useState(() => initialActive?.activeAddress ?? "");
  const [copiedAddress, setCopiedAddress] = useState<string | null>(null);
  const [copyError, setCopyError] = useState(false);
  const embedded = wallet.source === "embedded";
  const address = embedded ? (session?.addresses.includes(chosenAddress) ? chosenAddress : session?.addresses[0] ?? "") : linkedWallets[0]?.address ?? "";
  const copied = !!address && copiedAddress === address;
  const chainId = embedded ? chain : linkedWallets[0]?.chain_id ?? chain;
  const network = WALLET_NETWORKS.find(item => item.id === chainId)?.name ?? `Chain ${chainId}`;
  const linked = linkedWallets.some(item => item.address.toLowerCase() === address.toLowerCase() && item.chain_id === chainId);
  const active = embedded && session?.activeAddress === address && session.activeChainId === chainId;
  const pending = busy || !!session?.busy;
  const balance = useWalletBalance(address || null, address ? chainId : null, embedded ? {} : { provider: wallet.capture()?.provider, enabled: !!wallet.capture()?.provider });
  const failure = error ?? wallet.error ?? session?.error ?? null;
  const linkedDescription = !onOpenPayments ? "Use this wallet for paid tools in a conversation."
    : spendingAvailable ? "Choose a tool. Review and approve each payment." : "Your wallet is verified. Paid tools are not configured here yet.";
  async function copyAddress() {
    try { await navigator.clipboard.writeText(address); setCopiedAddress(address); setCopyError(false); }
    catch { setCopyError(true); }
  }
  const action = (() => {
    if (!available || loading) return null;
    if (!embedded) {
      if (linked) return spendingAvailable && canPurchase && onOpenPayments ? { label: "Browse paid tools", run: onOpenPayments } : null;
      return wallet.embeddedAvailable && !window.ethereum
        ? { label: "Set up a wallet", run: wallet.activateEmbedded }
        : { label: "Connect wallet", run: onConnect };
    }
    if (wallet.loading || !session?.ready || !session.walletsReady && session.authenticated) return null;
    if (!session.authenticated) return { label: "Sign in to wallet", run: session.login };
    if (!address) return { label: "Create wallet", run: session.create };
    if (!active) return { label: "Use this wallet", run: () => session.select(address, chainId) };
    if (!linked) return { label: "Connect wallet", run: onConnect };
    return spendingAvailable && canPurchase && onOpenPayments ? { label: "Browse paid tools", run: onOpenPayments } : null;
  })();
  if (settings) return <WalletSettings address={address} chainId={chainId} linkedWallets={linkedWallets} busy={pending} error={failure} onBack={closeSettings} onApply={(nextAddress, nextChain) => {
    setAddress(nextAddress); setChain(nextChain); session?.select(nextAddress, nextChain); closeSettings();
  }} onUnlink={onUnlink} onConnect={onConnect} />;
  return <div className="wallet-overview" data-wallet-address={address || undefined} data-auth-ready={session?.ready} data-wallets-ready={session?.walletsReady}>
    <div className="wallet-overview-top">
      <div className="wallet-identity"><span className="wallet-mark" aria-hidden="true"><Wallet size={20} /></span><div><span className="wallet-eyebrow">{embedded ? "Hearth wallet" : "Your wallet"}</span>{address ? <button type="button" className="wallet-copy" aria-label={copied ? "Address copied" : "Copy wallet address"} title={address} onClick={() => void copyAddress()}><span>{shortAddress(address)}</span>{copied ? <Check size={12} aria-hidden="true" /> : <Copy size={12} aria-hidden="true" />}</button> : <span className="wallet-identity-note">{embedded ? "Create or restore your account" : "Pay from a wallet you control"}</span>}</div></div>
      <button type="button" ref={manageButton} className="wallet-manage" aria-label="Manage wallet" onClick={() => openSettings("manage")}><Settings2 size={14} aria-hidden="true" />Manage</button>
    </div>
    {address ? <>
      <div className="wallet-balance">
        <div className="wallet-balance-caption"><span>Token balance</span><button type="button" className="wallet-network" ref={networkButton} onClick={() => openSettings("network")} aria-label={`Network: ${network}`}><span className={`wallet-network-dot ${chainId === 8453 || chainId === 84532 ? "is-base" : ""}`} aria-hidden="true" />{network}<ChevronDown size={11} aria-hidden="true" /></button></div>
        {balance.status === "ready" ? <div className="wallet-balance-number"><span>{balance.amount}</span><span className="wallet-currency">{balance.symbol}</span></div>
          : balance.status === "loading" ? <div className="wallet-balance-skeleton" role="status" aria-label="Loading wallet balance" />
          : <div className="wallet-balance-number wallet-balance-unknown">—<span className="wallet-currency">{balance.status === "unsupported" ? chainId === 84532 || chainId === 42431 ? "Test network" : "Unsupported network" : "Balance unavailable"}</span></div>}
        {balance.status === "error" && <button type="button" className="wallet-text-action" onClick={balance.refresh}><RefreshCw size={12} aria-hidden="true" />Retry balance</button>}
        <div className={`wallet-verification ${linked ? "is-verified" : ""}`}><span aria-hidden="true" />{linked ? embedded && !active ? "Verified · not active" : "Verified in Hearth" : active ? "Ready to verify" : "Not active in Hearth"}</div>
      </div>
      <div className="wallet-next-step"><h3>{linked ? "Wallet verified" : active ? "Connect to your workspace" : "Your wallet is ready"}</h3><p>{linked ? linkedDescription : active ? "Verify ownership with a signature. This does not authorize a payment." : "Activate this account and network before connecting to Hearth."}</p></div>
    </> : <div className="wallet-welcome"><h3>{embedded ? session?.authenticated ? "Create your wallet" : "Sign in to your wallet" : "Connect your wallet"}</h3><p>{embedded ? session?.authenticated ? "Create a wallet to pay for data and tools, one request at a time." : "Sign in to create or restore your wallet." : "Connect an existing wallet or set one up here. You approve every purchase."}</p></div>}
    {(loading || embedded && (wallet.loading || !session?.ready || session.authenticated && !session.walletsReady)) && <p role="status" className="wallet-loading">{loading ? "Loading wallet…" : wallet.loading ? "Loading wallet…" : !session?.ready ? "Preparing wallet…" : "Loading wallet accounts…"}</p>}
    {action && <button type="button" className="wallet-primary" disabled={pending} onClick={action.run}>{pending ? "Please wait…" : action.label}<ArrowUpRight size={17} aria-hidden="true" /></button>}
    {!embedded && !linked && wallet.embeddedAvailable && window.ethereum && <button type="button" className="wallet-text-action wallet-alternative" onClick={wallet.activateEmbedded}>Set up a wallet instead</button>}
    {failure && <p role="alert" className="wallet-error">{failure}</p>}
    {wallet.error && !wallet.loading && <button type="button" className="wallet-text-action" onClick={wallet.activateEmbedded}>Retry embedded wallet</button>}
    {copyError && <p role="status" className="wallet-error">Could not copy the address. Open Manage to select it.</p>}
    {!available && !loading && <p className="wallet-footnote">Wallet verification is not configured for this workspace.</p>}
    <footer className="wallet-overview-footer"><span><ShieldCheck size={13} aria-hidden="true" />Approval for every payment</span>{activity}</footer>
    {!canPurchase && linked && <p className="wallet-footnote">Only the thread owner can purchase tools in this workspace.</p>}
  </div>;
}
