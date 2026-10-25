import { useEffect, useRef, useState } from "react";
import { ArrowLeft, ArrowUpRight } from "lucide-react";
import { WALLET_NETWORKS, useWalletRuntime } from "./WalletRuntime";
import type { LinkedWallet } from "./types";

interface Props {
  address: string; chainId: number; linkedWallets: LinkedWallet[]; busy: boolean; error: string | null;
  onBack: () => void; onApply: (address: string, chainId: number) => void; onUnlink: (id: string) => void; onConnect: () => void;
}

export function WalletSettings({ address, chainId, linkedWallets, busy, error, onBack, onApply, onUnlink, onConnect }: Props) {
  const backButton = useRef<HTMLButtonElement>(null);
  useEffect(() => { backButton.current?.focus(); }, []);
  const wallet = useWalletRuntime();
  const session = wallet.embedded;
  const [nextAddress, setAddress] = useState(address);
  const [nextChain, setChain] = useState(chainId);
  const pending = busy || !!session?.busy;
  const addresses = session?.addresses ?? [];
  const selectedAddress = addresses.includes(nextAddress) ? nextAddress : addresses.includes(address) ? address : addresses[0] ?? "";
  return <div className="wallet-settings">
    <button type="button" className="wallet-back" ref={backButton} onClick={onBack}><ArrowLeft size={15} aria-hidden="true" />Back to wallet</button>
    <div className="wallet-settings-heading"><h3>Wallet settings</h3><p>Choose how you connect to Hearth.</p></div>
    {error && <p role="alert" className="wallet-error">{error}</p>}
    {wallet.embeddedAvailable && <label className="wallet-setting">Wallet source
      <select aria-label="Wallet source" value={wallet.source} onChange={event => {
        if (event.target.value === "embedded") wallet.activateEmbedded(); else wallet.selectInjected();
        onBack();
      }}><option value="injected">Browser wallet</option><option value="embedded">Embedded wallet</option></select>
    </label>}
    {wallet.source === "embedded" && session?.authenticated && session.walletsReady && !!session.addresses.length && <>
      {session.addresses.length > 1 ? <label className="wallet-setting">Account<select aria-label="Embedded account" value={selectedAddress} disabled={pending} onChange={event => setAddress(event.target.value)}>{session.addresses.map(item => <option key={item} value={item}>{item}</option>)}</select></label>
        : <div className="wallet-setting"><span>Wallet address</span><code aria-label="Embedded account">{selectedAddress}</code></div>}
      <label className="wallet-setting">Network<select aria-label="Wallet network" value={nextChain} disabled={pending} onChange={event => setChain(Number(event.target.value))}>{WALLET_NETWORKS.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}</select></label>
      <button type="button" className="wallet-primary" disabled={pending || !selectedAddress} onClick={() => onApply(selectedAddress, nextChain)}>Apply changes<ArrowUpRight size={16} aria-hidden="true" /></button>
    </>}
    {!!linkedWallets.length && <div className="wallet-linked-settings"><h4>Verified in Hearth</h4>{linkedWallets.map(item => {
      const network = WALLET_NETWORKS.find(network => network.id === item.chain_id)?.name ?? `Chain ${item.chain_id}`;
      return <div key={item.id}><span className="wallet-address">{item.address.slice(0, 6)}…{item.address.slice(-4)}<small>{network}</small></span><button type="button" className="wallet-text-action" aria-label={`Unlink wallet on ${network}`} disabled={pending} onClick={() => onUnlink(item.id)}>Unlink</button></div>;
    })}</div>}
    {wallet.source === "injected" && !!linkedWallets.length && <button type="button" className="wallet-text-action wallet-signout" disabled={pending} onClick={onConnect}>Connect another wallet</button>}
    {wallet.source === "embedded" && session?.authenticated && <button type="button" className="wallet-text-action wallet-signout" disabled={!!session.busy} onClick={() => { session.disconnect(); onBack(); }}>Sign out of wallet</button>}
  </div>;
}
