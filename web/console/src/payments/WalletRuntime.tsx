import { Component, createContext, useCallback, useContext, useEffect, useRef, useState, type ComponentType, type ReactNode } from "react";
import type { WalletProvider } from "./types";

export const WALLET_NETWORKS = [
  { id: 8453, name: "Base" }, { id: 84532, name: "Base Sepolia" },
  { id: 4217, name: "Tempo" }, { id: 42431, name: "Tempo Moderato" },
] as const;

export interface WalletSnapshot { provider: WalletProvider; isCurrent: () => boolean }
export interface EmbeddedSession {
  ready: boolean; walletsReady: boolean; authenticated: boolean; busy: boolean; error: string | null;
  addresses: string[]; activeAddress: string | null; activeChainId: number | null;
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
