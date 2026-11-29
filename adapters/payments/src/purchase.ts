import { createHash } from 'node:crypto';

const UNSIGNED_INTEGER = /^(0|[1-9][0-9]*)$/;

export interface VendorRequest {
  url: string;
  method: string;
  body?: string;
  headers?: Record<string, string>;
}

export interface Quote {
  protocol: 'x402' | 'mpp';
  requestDigest: string;
  offerDigest: string;
  network: string;
  asset: string;
  recipient: string;
  amount: string;
  expiresAt: number;
}

export interface ExecutionPermit {
  purchaseId: string;
  requestDigest: string;
  offerDigest: string;
  maxAmount: string;
  expiresAt: number;
}

export interface PurchaseResult {
  fulfillment: 'returned' | 'failed';
  /** Protocol-parsed merchant evidence; independent settlement reconciliation is required. */
  receipt: unknown;
  result: unknown;
}

/** Idempotent authority check: called before signing and again before sending, never a reservation. */
export type AuthorizationGate = (permit: Readonly<ExecutionPermit>, quote: Readonly<Quote>) => Promise<void>;

export function digest(value: unknown): string {
  return createHash('sha256').update(JSON.stringify(value)).digest('hex');
}

export function requestDigest(request: VendorRequest): string {
  const headers = [...new Headers(request.headers)].sort(([a], [b]) => a.localeCompare(b));
  return digest({ url: new URL(request.url).href, method: request.method.toUpperCase(), headers, body: request.body ?? null });
}

export function atomic(value: string): bigint {
  if (!UNSIGNED_INTEGER.test(value)) throw new Error('amount must be an unsigned atomic integer');
  return BigInt(value);
}

/** A process-local signing boundary. The caller must journal/reserve before authorizing it. */
export function createPurchase(
  offered: Quote,
  submit: (recheck: () => Promise<void>) => Promise<PurchaseResult>,
  authorize: AuthorizationGate,
  now: () => number = () => Math.floor(Date.now() / 1000),
) {
  const quote = Object.freeze({ ...offered });
  atomic(quote.amount);
  let state: 'quoted' | 'authorizing' | 'submitting' | 'submitted' | 'uncertain' = 'quoted';
  return {
    quote,
    status: () => state,
    async execute(input: ExecutionPermit): Promise<PurchaseResult> {
      if (state !== 'quoted') throw new Error('purchase already submitted or in progress');
      const permit = Object.freeze({ ...input });
      if (!permit.purchaseId || permit.requestDigest !== quote.requestDigest || permit.offerDigest !== quote.offerDigest
        || atomic(permit.maxAmount) < atomic(quote.amount)
        || !Number.isSafeInteger(permit.expiresAt) || !Number.isSafeInteger(quote.expiresAt)
        || now() >= Math.min(permit.expiresAt, quote.expiresAt)) throw new Error('execution permit does not match the quote or expired');
      state = 'authorizing';
      const recheck = async () => {
        if (now() >= Math.min(permit.expiresAt, quote.expiresAt)) throw new Error('execution permit expired during authorization');
        await authorize(permit, quote);
        if (now() >= Math.min(permit.expiresAt, quote.expiresAt)) throw new Error('execution permit expired during authorization');
      };
      try {
        await recheck();
      } catch (error) {
        state = 'quoted';
        throw error;
      }
      state = 'submitting';
      try {
        const result = await submit(recheck);
        state = 'submitted';
        return result;
      } catch (error) {
        state = 'uncertain';
        throw error;
      }
    },
  };
}

export type PreparedPurchase = ReturnType<typeof createPurchase>;
