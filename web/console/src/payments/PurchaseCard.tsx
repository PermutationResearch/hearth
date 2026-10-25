import type { Purchase } from "./types";

const labels: Record<Purchase["state"], string> = {
  preparing: "Preparing quote", quoted: "Review quote", approved: "Approved", submitted: "Submitted", uncertain: "Payment uncertain",
  completed: "Completed", failed: "Failed", cancelled: "Cancelled",
};
const printable = (value: unknown) => typeof value === "string" ? value : JSON.stringify(value, null, 2);

export function PurchaseCard({ purchase: p, busy, onPay, onCancel, transfer, onRecover, onFinish }: {
  purchase: Purchase; busy: boolean; onPay: (p: Purchase) => void; onCancel: (p: Purchase) => void;
  transfer: string | null; onRecover: (p: Purchase) => void;
  onFinish: (p: Purchase) => void;
}) {
  const paidAccessPending = p.mode === "retail" && p.receipt != null && (p.state === "submitted" || p.state === "uncertain");
  return <article className="purchase-card" aria-label={`${p.service_name} purchase`}>
    <header><h3>{p.service_name}</h3><span role="status">{p.state === "uncertain" && p.receipt != null ? "Tool outcome uncertain" : labels[p.state]}</span></header>
    <p className="small dim">{p.mode === "direct" ? "Pay vendor directly" : "Hearth MCP access"} · {p.protocol.toUpperCase()}</p>
    {p.quote && <>
      <p className="purchase-total mono">{p.quote.amount} atomic units</p>
      <dl className="purchase-terms">
        <dt>Recipient</dt><dd className="mono">{p.quote.recipient}</dd>
        <dt>Token</dt><dd className="mono">{p.quote.asset}</dd>
        <dt>Network</dt><dd className="mono">{p.quote.network}</dd>
        <dt>Payer</dt><dd className="mono">{p.wallet_address}</dd>
        <dt>Quote expires</dt><dd>{new Date(p.quote.expiresAt * 1000).toLocaleString()}</dd>
        {p.retail && <><dt>Vendor cost</dt><dd>{p.retail.wholesale_amount} atomic units</dd><dt>Hearth margin</dt><dd>{p.retail.margin_amount} atomic units</dd></>}
      </dl>
      <p className="small dim">Network fees are excluded from this token amount and are shown by your wallet.</p>
    </>}
    {p.state === "quoted" && !transfer && <div className="purchase-actions">
      <button type="button" disabled={busy || !p.quote} onClick={() => onPay(p)}>Approve and pay</button>
      <button type="button" className="quiet" disabled={busy} onClick={() => onCancel(p)}>Cancel quote</button>
    </div>}
    {p.state === "approved" && !transfer && <div className="purchase-actions"><p className="small">This quote was approved. Refresh its status before creating another purchase.</p><button type="button" className="quiet" disabled={busy} onClick={() => onCancel(p)}>Cancel unsubmitted purchase</button></div>}
    {(p.state === "submitted" || p.state === "uncertain") && <p className="small">{paidAccessPending
      ? "Payment is confirmed. You can check for pending access without paying again."
      : p.receipt != null ? "Payment is confirmed; the tool outcome is unknown. This tool call will not be repeated automatically."
      : "Payment may have moved. This purchase will not be paid again; refresh for its recorded outcome."}</p>}
    {paidAccessPending && <div className="purchase-actions"><button type="button" className="secondary" disabled={busy} onClick={() => onFinish(p)}>Finish paid access</button></div>}
    {transfer && <div className="purchase-recovery">
      <p className="small">A known transfer needs broker acknowledgement. Recovery submits the same transfer and does not ask your wallet to pay again.</p>
      <p className="small mono">{transfer}</p>
      <button type="button" className="secondary" disabled={busy} onClick={() => onRecover(p)}>Recover payment</button>
    </div>}
    {p.error && <p role="alert">{p.error}</p>}
    {p.receipt != null && <details open><summary>Payment receipt</summary><pre>{printable(p.receipt)}</pre></details>}
    {p.result != null && <details open><summary>Tool result</summary><pre>{printable(p.result)}</pre></details>}
  </article>;
}
