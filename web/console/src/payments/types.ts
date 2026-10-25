export interface WalletProvider {
  request(input: { method: string; params?: unknown[] }): Promise<unknown>;
}
declare global { interface Window { ethereum?: WalletProvider } }

export interface LinkedWallet { id: string; address: string; chain_id: number }
export interface Wallets { available: boolean; wallets: LinkedWallet[] }
export interface PaymentService {
  id: string; name: string; mode: "direct" | "retail"; protocol: "x402" | "mpp";
  network: string; asset: string; recipient: string; max_amount: string;
}
export interface PaymentServices { available: boolean; services: PaymentService[] }
export interface PurchaseQuote {
  protocol: "x402" | "mpp"; requestDigest: string; offerDigest: string;
  network: string; asset: string; recipient: string; amount: string; expiresAt: number;
}
export interface WalletInstruction { method: string; params: unknown[]; broadcasts: boolean }
export interface Purchase {
  id: string; thread_id: string; service_id: string; service_name: string;
  mode: "direct" | "retail"; protocol: "x402" | "mpp"; wallet_id: string; wallet_address: string; chain_id: number;
  state: "preparing" | "quoted" | "approved" | "submitted" | "uncertain" | "completed" | "failed" | "cancelled";
  quote: PurchaseQuote | null;
  retail: { wholesale_amount: string; retail_amount: string; margin_amount: string } | null;
  signing: WalletInstruction | null; result: unknown; receipt: unknown; error: string | null;
}
