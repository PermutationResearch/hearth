import { Mppx, Transport } from 'mppx/client';
import { Receipt, type Challenge, type Mcp } from 'mppx';
import { atomic, createPurchase, digest, requestDigest, type AuthorizationGate, type PurchaseResult, type VendorRequest } from './purchase.ts';
import { useResponse } from './response.ts';

export interface MppPolicy { chainId: number; asset: string; recipient: string; maxAmount: string }

interface MppHttpClient {
  rawFetch: typeof fetch;
  preparePayment(response: Response, options: { request: RequestInit }): Promise<{
    challenge: Challenge.Challenge;
    createCredential(): Promise<string>;
    setCredential(request: RequestInit, credential: string): RequestInit;
  }>;
}

function offer(challenge: Challenge.Challenge, policy: MppPolicy) {
  const { request } = challenge;
  const details = request.methodDetails as { chainId?: number; splits?: unknown[] } | undefined;
  if (challenge.method !== 'tempo' || challenge.intent !== 'charge' || details?.chainId !== policy.chainId
    || typeof request.currency !== 'string' || request.currency.toLowerCase() !== policy.asset.toLowerCase()
    || typeof request.recipient !== 'string' || request.recipient.toLowerCase() !== policy.recipient.toLowerCase()
    || typeof request.amount !== 'string' || atomic(request.amount) > atomic(policy.maxAmount)
    || details?.splits?.length) throw new Error('MPP challenge does not match the configured service policy');
  if (!challenge.expires || !Number.isFinite(Date.parse(challenge.expires))) throw new Error('MPP challenge requires an expiry');
  return { network: `eip155:${policy.chainId}`, asset: request.currency, recipient: request.recipient, amount: request.amount, expiresAt: Math.floor(Date.parse(challenge.expires) / 1000) };
}

export async function probeMpp(
  request: VendorRequest, client: MppHttpClient, policy: MppPolicy, authorize: AuthorizationGate,
  now: () => number = () => Math.floor(Date.now() / 1000),
) {
  const captured = structuredClone(request);
  const init: RequestInit = { method: captured.method, body: captured.body, headers: captured.headers, redirect: 'manual' };
  const response = await client.rawFetch(captured.url, init);
  const prepared = await useResponse(response, async response => {
    if (response.status !== 402) throw new Error('vendor did not return an MPP payment offer');
    return client.preparePayment(response, { request: init });
  });
  const quote = { protocol: 'mpp' as const, requestDigest: requestDigest(captured), offerDigest: digest(prepared.challenge), ...offer(prepared.challenge, policy) };
  return createPurchase(quote, async recheck => {
    const credential = await prepared.createCredential();
    await recheck();
    const paid = await client.rawFetch(captured.url, { ...prepared.setCredential(init, credential), redirect: 'manual' });
    return useResponse<PurchaseResult>(paid, async paid => {
      const raw = paid.headers.get('payment-receipt');
      return { fulfillment: paid.ok ? 'returned' : 'failed', receipt: raw ? Receipt.deserialize(raw) : null, result: await paid.text() };
    });
  }, authorize, now);
}

export async function prepareMppMcp(
  request: VendorRequest, args: Mcp.Request, paymentResponse: Mcp.Response, methods: Mppx.Methods,
  policy: MppPolicy, authorize: AuthorizationGate, call: (request: Mcp.Request) => Promise<Mcp.Response>,
  now: () => number = () => Math.floor(Date.now() / 1000),
) {
  const captured = structuredClone(args);
  const client = Mppx.create({ methods, transport: Transport.mcp(), polyfill: false });
  const prepared = await client.preparePayment(paymentResponse, { request: captured });
  const quote = { protocol: 'mpp' as const, requestDigest: digest({ request: requestDigest(request), args: captured }), offerDigest: digest(prepared.challenge), ...offer(prepared.challenge, policy) };
  return createPurchase(quote, async recheck => {
    const credential = await prepared.createCredential();
    await recheck();
    const response = await call(prepared.setCredential(captured, credential));
    const receipt = response.result?._meta?.['org.paymentauth/receipt'];
    return { fulfillment: response.error || response.result?.isError ? 'failed' : 'returned', receipt: receipt ? Receipt.Schema.parse(receipt) : null, result: response };
  }, authorize, now);
}
