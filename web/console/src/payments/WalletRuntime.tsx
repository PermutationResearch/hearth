import { Component, createContext, useCallback, useContext, useEffect, useRef, useState, type ComponentType, type ReactNode } from "react";
import type { WalletProvider } from "./types";

export const WALLET_NETWORKS = [
  { id: 8453, name: "Base" }, { id: 84532, name: "Base Sepolia" },
  { id: 4217, name: "Tempo" }, { id: 42431, name: "Tempo Moderato" },
] as const;

export interface WalletSnapshot { provider: WalletProvider; isCurrent: () => boolean }
export interface EmbeddedSession {
  ready: boolean; walletsReady: boolean; authenticated: boolean; busy: boolean; error: string | null;
  addresses: string[]; activeAddress: string | null;
  login: () => void; create: () => void; disconnect: () => void;
  select: (address: string, chain: number) => void;
}
export interface EmbeddedBridgeProps {
  appId: string;
  publish: (session: EmbeddedSession | null) => void;
  selectProvider: (provider: WalletProvider | null, valid?: () => boolean) => void;
}
interface Runtime {
  source: "injected" | "embedded"; embeddedAvailable: boolean; loading: boolean; error: string | null;
  embedded: EmbeddedSession | null;
  selectInjected: () => void; activateEmbedded: () => void;
  capture: () => WalletSnapshot | null;
}

function injectedSnapshot(): WalletSnapshot | null {
  const provider = window.ethereum;
  return provider ? { provider, isCurrent: () => window.ethereum === provider } : null;
}
const fallback: Runtime = { source: "injected", embeddedAvailable: false, loading: false, error: null, embedded: null,
  selectInjected: () => {}, activateEmbedded: () => {}, capture: injectedSnapshot };
const WalletRuntime = createContext<Runtime>(fallback);
export const useWalletRuntime = () => useContext(WalletRuntime);

class EmbeddedBoundary extends Component<{ children: ReactNode; onError: () => void }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  componentDidCatch() { this.props.onError(); }
  render() { return this.state.failed ? null : this.props.children; }
}

/** The application stays mounted while the optional SDK mounts as a sibling. */
export function WalletRuntimeProvider({ children, appId = import.meta.env.VITE_PRIVY_APP_ID }: { children: ReactNode; appId?: string }) {
  const configured = typeof appId === "string" && appId.trim().length > 0;
  const [attempt, setAttempt] = useState(0);
  const [source, setSource] = useState<Runtime["source"]>("injected");
  const [Bridge, setBridge] = useState<ComponentType<EmbeddedBridgeProps> | null>(null);
  const [embedded, setEmbedded] = useState<EmbeddedSession | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const mounted = useRef(true);
  const current = useRef<{ source: Runtime["source"]; generation: number; provider: WalletProvider | null; valid: () => boolean }>({ source: "injected", generation: 0, provider: null, valid: () => false });
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; current.current.generation++; }; }, []);
  const selectProvider = useCallback((provider: WalletProvider | null, valid: () => boolean = () => false) => {
    current.current = { ...current.current, generation: current.current.generation + 1, provider, valid };
  }, []);
  const publish = useCallback((session: EmbeddedSession | null) => { if (mounted.current) setEmbedded(session); }, []);
  function selectInjected() {
    current.current = { source: "injected", generation: current.current.generation + 1, provider: null, valid: () => false };
    setSource("injected"); setEmbedded(null); setError(null);
  }
  async function activateEmbedded() {
    if (!configured || loading) return;
    current.current = { source: "embedded", generation: current.current.generation + 1, provider: null, valid: () => false };
    setSource("embedded"); setError(null); setAttempt(value => value + 1);
    if (Bridge) return;
    setLoading(true);
    try {
      const module = await import("./PrivyBridge");
      if (mounted.current) setBridge(() => module.default);
    } catch { if (mounted.current) setError("Could not load the embedded wallet. Try again or use a browser wallet."); }
    finally { if (mounted.current) setLoading(false); }
  }
  function capture(): WalletSnapshot | null {
    const snapshot = current.current;
    const generation = snapshot.generation;
    const provider = snapshot.source === "injected" ? window.ethereum : snapshot.provider;
    if (!provider || (snapshot.source === "embedded" && !snapshot.valid())) return null;
    return { provider, isCurrent: () => mounted.current && current.current.generation === generation
      && (snapshot.source === "injected" ? current.current.source === "injected" && window.ethereum === provider : current.current.source === "embedded" && current.current.provider === provider && current.current.valid()) };
  }
  return <WalletRuntime.Provider value={{ source, embeddedAvailable: configured, loading, error, embedded, selectInjected, activateEmbedded: () => void activateEmbedded(), capture }}>
    {children}
    {source === "embedded" && Bridge && configured && <EmbeddedBoundary key={attempt} onError={() => setError("The embedded wallet could not start. Retry it or use a browser wallet.")}><Bridge appId={appId!.trim()} publish={publish} selectProvider={selectProvider} /></EmbeddedBoundary>}
  </WalletRuntime.Provider>;
}

export function WalletSourceControls() {
  const wallet = useWalletRuntime();
  const [chain, setChain] = useState<number>(8453);
  const [address, setAddress] = useState("");
  if (!wallet.embeddedAvailable) return null;
  const session = wallet.embedded;
  const selected = session?.addresses.includes(address) ? address : session?.addresses[0] ?? "";
  return <div className="wallet-source-controls" data-auth-ready={session?.ready} data-wallets-ready={session?.walletsReady}>
    <label className="small">Wallet source <select aria-label="Wallet source" value={wallet.source} onChange={event => event.target.value === "injected" ? wallet.selectInjected() : wallet.activateEmbedded()}>
      <option value="injected">Browser wallet</option><option value="embedded">Embedded wallet</option>
    </select></label>
    {wallet.source === "embedded" && <>
      <span className="small dim">Wallet sign-in is separate from your Hearth account.</span>
      {wallet.loading && <span role="status">Loading wallet…</span>}
      {session && !session.ready && <span role="status">Preparing wallet…</span>}
      {session?.ready && !session.authenticated && <button type="button" className="secondary small" onClick={session.login}>Sign in to wallet</button>}
      {session?.ready && session.authenticated && <>
        {!session.walletsReady && <span role="status">Loading wallet accounts…</span>}
        {session.walletsReady && (!session.addresses.length ? <button type="button" className="secondary small" disabled={session.busy} onClick={session.create}>Create embedded wallet</button> : <>
          <label className="small">Embedded account <select aria-label="Embedded account" value={selected} disabled={session.busy} onChange={event => setAddress(event.target.value)}>{session.addresses.map(item => <option key={item} value={item}>{item}</option>)}</select></label>
          <label className="small">Wallet network <select aria-label="Wallet network" value={chain} disabled={session.busy} onChange={event => setChain(Number(event.target.value))}>{WALLET_NETWORKS.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}</select></label>
          <button type="button" className="secondary small" disabled={session.busy || !selected} onClick={() => session.select(selected, chain)}>Use embedded account</button>
          {session.activeAddress && <span className="small">Embedded account selected. Connect wallet to prove ownership.</span>}
        </>)}
        <button type="button" className="quiet small" disabled={session.busy} onClick={session.disconnect}>Sign out of wallet</button>
      </>}
      {(wallet.error || session?.error) && <span role="alert" className="small">{wallet.error ?? session?.error}</span>}
      {wallet.error && !wallet.loading && <button type="button" className="quiet small" onClick={wallet.activateEmbedded}>Retry embedded wallet</button>}
    </>}
  </div>;
}
