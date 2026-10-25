import { PrivyProvider, useCreateWallet, usePrivy, useWallets, type PrivyClientConfig, type WalletWithMetadata } from "@privy-io/react-auth";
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

// useWallets.ready also waits for external connectors, which remain disabled.
// Linked metadata plus an actual connected wallet prove embedded proxy readiness.
function embeddedState(sdk: ReturnType<typeof usePrivy>, connected: ReturnType<typeof useWallets>) {
  if (!sdk.ready || !sdk.authenticated || !sdk.user || !Array.isArray(sdk.user.linkedAccounts)) return { ready: false, wallets: [] };
  const linked = sdk.user.linkedAccounts.filter((account): account is WalletWithMetadata => account.type === "wallet" && account.walletClientType === "privy" && account.chainType === "ethereum");
  const wallets = connected.wallets.filter(wallet => wallet.walletClientType === "privy" && linked.some(account => account.address.toLowerCase() === wallet.address.toLowerCase()));
  return { ready: linked.every(account => wallets.some(wallet => wallet.address.toLowerCase() === account.address.toLowerCase())), wallets };
}

function Session({ publish, selectProvider }: EmbeddedBridgeProps) {
  const sdk = usePrivy();
  const connected = useWallets();
  const { createWallet } = useCreateWallet();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [active, setActive] = useState<{ address: string; chainId: number } | null>(null);
  const activeAddress = active?.address ?? null;
  const activeChainId = active?.chainId ?? null;
  const mounted = useRef(true);
  const live = useRef({ sdk, connected, createWallet });
  live.current = { sdk, connected, createWallet };
  const userId = sdk.user?.id ?? null;
  const identity = useRef(userId);
  const embedded = embeddedState(sdk, connected);
  const addresses = embedded.wallets.map(wallet => wallet.address);
  const accountKey = addresses.join(",");
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; selectProvider(null); publish(null); };
  }, [publish, selectProvider]);
  useEffect(() => {
    if (identity.current !== userId || !sdk.authenticated || !embedded.ready || (activeAddress && !addresses.includes(activeAddress))) {
      identity.current = userId; selectProvider(null); setActive(null);
    }
  }, [userId, sdk.authenticated, embedded.ready, activeAddress, accountKey, selectProvider]);
  const actions = useCallback(() => ({
    login() {
      setError(null);
      try { live.current.sdk.login(); } catch { setError("Could not open wallet sign-in."); }
    },
    create() {
      const current = embeddedState(live.current.sdk, live.current.connected);
      if (busy || !current.ready || current.wallets.length) return;
      setBusy(true); setError(null);
      void live.current.createWallet().catch(() => { if (mounted.current) setError("Could not create an embedded wallet."); }).finally(() => { if (mounted.current) setBusy(false); });
    },
    disconnect() {
      selectProvider(null); setActive(null); setError(null); setBusy(true);
      void live.current.sdk.logout().catch(() => { if (mounted.current) setError("Could not sign out of the wallet."); }).finally(() => { if (mounted.current) setBusy(false); });
    },
    select(address: string, chain: number) {
      if (busy || !WALLET_NETWORKS.some(network => network.id === chain)) return;
      const actor = live.current.sdk.user?.id;
      const current = embeddedState(live.current.sdk, live.current.connected);
      const wallet = current.wallets.find(item => item.address === address);
      if (!actor || !current.ready || !wallet) return;
      selectProvider(null); setActive(null); setBusy(true); setError(null);
      const valid = () => {
        const current = embeddedState(live.current.sdk, live.current.connected);
        return mounted.current && current.ready && live.current.sdk.user?.id === actor
          && current.wallets.some(item => item.address === address);
      };
      void (async () => {
        await wallet.switchChain(chain);
        const provider = await wallet.getEthereumProvider();
        if (!valid()) throw new Error("Wallet session changed.");
        selectProvider({ request: input => provider.request(input) }, valid);
        setActive({ address, chainId: chain });
      })().catch(() => { if (mounted.current) setError("Could not select this wallet and network. Try again after signing in."); }).finally(() => { if (mounted.current) setBusy(false); });
    },
  }), [busy, selectProvider]);
  const action = actions();
  useEffect(() => {
    publish({ ready: sdk.ready, walletsReady: embedded.ready, authenticated: sdk.authenticated, busy, error: error ?? sdk.error?.message ?? null,
      addresses, activeAddress, activeChainId, ...action });
  }, [sdk.ready, sdk.authenticated, sdk.error?.message, embedded.ready, busy, error, accountKey, activeAddress, activeChainId, actions, publish]);
  return null;
}
