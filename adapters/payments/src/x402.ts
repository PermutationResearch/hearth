import { x402HTTPClient, type x402Client } from '@x402/core/client';
import type { PaymentRequired, PaymentRequirements } from '@x402/core/types';
import { attachPaymentToMeta, extractPaymentRequiredFromError, extractPaymentResponseFromMeta, type MCPResultWithMeta } from '@x402/mcp';
import { atomic, createPurchase, digest, requestDigest, type AuthorizationGate, type PurchaseResult, type VendorRequest } from './purchase.ts';
import { useResponse } from './response.ts';

export interface X402Policy {
  network: string;
  asset: string;
  recipient: string;
  maxAmount: string;
  /** Explicit configured MCP resource URI; defaults to the requested service URL. */
  resource?: string;
}

function select(required: PaymentRequired, policy: X402Policy): PaymentRequirements {
  if (required.x402Version !== 2) throw new Error('only x402 v2 is qualified');
  const offer = required.accepts.find(item => item.scheme === 'exact' && item.network === policy.network
    && item.asset.toLowerCase() === policy.asset.toLowerCase() && item.payTo.toLowerCase() === policy.recipient.toLowerCase()
    && atomic(item.amount) <= atomic(policy.maxAmount));
  if (!offer) throw new Error('no x402 offer matches the configured service policy');
  return structuredClone(offer);
}

export async function probeX402(
  request: VendorRequest, client: x402Client, policy: X402Policy, authorize: AuthorizationGate,
  send: typeof fetch = fetch, now: () => number = () => Math.floor(Date.now() / 1000),
) {
  const captured = structuredClone(request);
  const init: RequestInit = { method: captured.method, headers: captured.headers, body: captured.body, redirect: 'manual' };
  const response = await send(captured.url, init);
  const http = new x402HTTPClient(client);
  const required = await useResponse(response, response => {
    if (response.status !== 402) throw new Error(`vendor did not return a payment offer (${response.status})`);
    return http.getPaymentRequiredResponse(name => response.headers.get(name));
  });
  const offer = select(required, policy);
  if (required.resource?.url !== captured.url) throw new Error('x402 resource does not match requested URL');
  const quote = { protocol: 'x402' as const, requestDigest: requestDigest(captured), offerDigest: digest({ required, offer }), network: offer.network, asset: offer.asset, recipient: offer.payTo, amount: offer.amount, expiresAt: now() + offer.maxTimeoutSeconds };
  return createPurchase(quote, async recheck => {
    const payload = await http.createPaymentPayload({ ...required, accepts: [offer] });
    const headers = new Headers(captured.headers);
    for (const [name, value] of Object.entries(http.encodePaymentSignatureHeader(payload))) headers.set(name, value);
    await recheck();
    const paid = await send(captured.url, { ...init, headers });
    return useResponse<PurchaseResult>(paid, async paid => {
      const receipt = paid.headers.has('payment-response') ? http.getPaymentSettleResponse(name => paid.headers.get(name)) : null;
      return { fulfillment: paid.ok ? 'returned' : 'failed', receipt, result: await paid.text() };
    });
  }, authorize, now);
}

/** Direct MCP envelope boundary; the caller owns the connected MCP client's lifetime. */
export function prepareX402Mcp(
  request: VendorRequest, args: { name: string; arguments?: Record<string, unknown> }, paymentError: unknown,
  client: x402Client, policy: X402Policy, authorize: AuthorizationGate,
  call: (params: Parameters<typeof attachPaymentToMeta>[0]) => Promise<MCPResultWithMeta>,
  now: () => number = () => Math.floor(Date.now() / 1000),
) {
  const received = extractPaymentRequiredFromError(paymentError);
  if (!received) throw new Error('MCP response is not an x402 payment challenge');
  const required = structuredClone(received);
  if (required.resource?.url !== (policy.resource ?? request.url)) throw new Error('x402 MCP resource does not match configured service resource');
  const offer = select(required, policy);
  const captured = structuredClone(args);
  const quote = { protocol: 'x402' as const, requestDigest: digest({ request: requestDigest(request), args: captured }), offerDigest: digest({ required, offer }), network: offer.network, asset: offer.asset, recipient: offer.payTo, amount: offer.amount, expiresAt: now() + offer.maxTimeoutSeconds };
  return createPurchase(quote, async recheck => {
    const payload = await client.createPaymentPayload({ ...required, accepts: [offer] });
    await recheck();
    const result = await call(attachPaymentToMeta(captured, payload));
    return { fulfillment: result.isError ? 'failed' : 'returned', receipt: extractPaymentResponseFromMeta(result), result };
  }, authorize, now);
}
