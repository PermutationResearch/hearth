import { PrivyProvider, useCreateWallet, usePrivy, useWallets, type PrivyClientConfig } from "@privy-io/react-auth";
import { addRpcUrlOverrideToChain } from "@privy-io/chains";
import { base, baseSepolia, tempo, tempoModerato } from "viem/chains";
import { useCallback, useEffect, useRef, useState } from "react";
import { WALLET_NETWORKS, type EmbeddedBridgeProps } from "./WalletRuntime";

export const PRIVY_CONFIG: PrivyClientConfig = {
  loginMethods: ["email"],
  appearance: { walletChainType: "ethereum-only", walletList: [] },
  externalWallets: { disableAllExternalWallets: true, walletConnect: { enabled: false } },
  embeddedWallets: { ethereum: { createOnLogin: "off" }, showWalletUIs: true },
  defaultChain: addRpcUrlOverrideToChain(base, "https://mainnet.base.org"),
  supportedChains: [
    addRpcUrlOverrideToChain(base, "https://mainnet.base.org"),
    addRpcUrlOverrideToChain(baseSepolia, "https://sepolia.base.org"),
    addRpcUrlOverrideToChain(tempo, "https://rpc.tempo.xyz"),
    addRpcUrlOverrideToChain(tempoModerato, "https://rpc.moderato.tempo.xyz"),
  ],
};

/** Loaded only after an explicit embedded-wallet selection. It does not sign. */
export default function PrivyBridge(props: EmbeddedBridgeProps) {
  return <PrivyProvider appId={props.appId} config={PRIVY_CONFIG}><Session {...props} /></PrivyProvider>;
}

function Session({ publish, selectProvider }: EmbeddedBridgeProps) {
  const sdk = usePrivy();
  const connected = useWallets();
  const { createWallet } = useCreateWallet();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [activeAddress, setActiveAddress] = useState<string | null>(null);
  const mounted = useRef(true);
  const live = useRef({ sdk, connected, createWallet });
  live.current = { sdk, connected, createWallet };
  const userId = sdk.user?.id ?? null;
  const identity = useRef(userId);
  const addresses = connected.wallets.filter(wallet => wallet.walletClientType === "privy").map(wallet => wallet.address);
  const accountKey = addresses.join(",");
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; selectProvider(null); publish(null); };
  }, [publish, selectProvider]);
  useEffect(() => {
    if (identity.current !== userId || !sdk.authenticated || !connected.ready || (activeAddress && !addresses.includes(activeAddress))) {
      identity.current = userId; selectProvider(null); setActiveAddress(null);
    }
  }, [userId, sdk.authenticated, connected.ready, activeAddress, accountKey, selectProvider]);
  const actions = useCallback(() => ({
    login() {
      setError(null);
      try { live.current.sdk.login(); } catch { setError("Could not open wallet sign-in."); }
    },
    create() {
      if (busy || !live.current.sdk.authenticated) return;
      setBusy(true); setError(null);
      void live.current.createWallet().catch(() => { if (mounted.current) setError("Could not create an embedded wallet."); }).finally(() => { if (mounted.current) setBusy(false); });
    },
    disconnect() {
      selectProvider(null); setActiveAddress(null); setError(null); setBusy(true);
      void live.current.sdk.logout().catch(() => { if (mounted.current) setError("Could not sign out of the wallet."); }).finally(() => { if (mounted.current) setBusy(false); });
    },
    select(address: string, chain: number) {
      if (busy || !WALLET_NETWORKS.some(network => network.id === chain)) return;
      const actor = live.current.sdk.user?.id;
      const wallet = live.current.connected.wallets.find(item => item.walletClientType === "privy" && item.address === address);
      if (!actor || !live.current.sdk.authenticated || !wallet) return;
      selectProvider(null); setActiveAddress(null); setBusy(true); setError(null);
      const valid = () => mounted.current && live.current.sdk.authenticated && live.current.sdk.user?.id === actor
        && live.current.connected.wallets.some(item => item.walletClientType === "privy" && item.address === address);
      void (async () => {
        await wallet.switchChain(chain);
        const provider = await wallet.getEthereumProvider();
        if (!valid()) throw new Error("Wallet session changed.");
        selectProvider({ request: input => provider.request(input) }, valid);
        setActiveAddress(address);
      })().catch(() => { if (mounted.current) setError("Could not select this wallet and network. Try again after signing in."); }).finally(() => { if (mounted.current) setBusy(false); });
    },
  }), [busy, selectProvider]);
  const action = actions();
  useEffect(() => {
    publish({ ready: sdk.ready, walletsReady: connected.ready, authenticated: sdk.authenticated, busy, error: error ?? sdk.error?.message ?? null,
      addresses, activeAddress, ...action });
  }, [sdk.ready, sdk.authenticated, sdk.error?.message, connected.ready, busy, error, accountKey, activeAddress, actions, publish]);
  return null;
}
