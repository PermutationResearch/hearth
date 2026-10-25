import { ErrorNote } from "../components/ErrorNote";
import { WalletConnect } from "../payments/WalletConnect";
import { useMe } from "../queries";
import "../payments/styles.css";
import "./AccountWallet.css";

/** A person's wallet belongs to their account, independently of any thread or machine. */
export function AccountWallet() {
  const me = useMe();
  if (me.isPending) return <p role="status" className="loading">Loading your account…</p>;
  if (me.error) return <ErrorNote error={me.error} what="your account" />;
  const person = me.data?.user.id;
  return <article className="wallet-account-page">
    <header className="wallet-account-head"><h1>Wallet</h1><p>Manage the wallet you use for paid tools.</p></header>
    {person && <section className="wallet-account-surface" aria-label="Wallet account">
      <WalletConnect key={person} person={person} spendingAvailable={false} />
    </section>}
  </article>;
}
