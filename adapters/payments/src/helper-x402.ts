import { x402Client, x402HTTPClient } from '@x402/core/client';
import { HTTPFacilitatorClient, x402ResourceServer } from '@x402/core/server';
import type { PaymentPayload, PaymentRequired, PaymentRequirements, SettleResponse } from '@x402/core/types';
import { ExactEvmScheme as ClientScheme } from '@x402/evm/exact/client';
import { ExactEvmScheme as ServerScheme } from '@x402/evm/exact/server';
import { extractPaymentRequiredFromError, extractPaymentResponseFromMeta } from '@x402/mcp';
import { parseAbi, parseEventLogs, verifyTypedData, type Hex, type TypedDataDefinition } from 'viem';
import { assertChain, assertRequest, body, resolved, send, settledReceipt } from './helper-io.ts';
import { callMcp } from './helper-mcp.ts';
import { canonical, hash, object, requireThat, same, type Execution, type Prepared, type Service } from './helper-types.ts';

const placeholder = `0x${'00'.repeat(65)}` as Hex;
const transferAbi = parseAbi(['event Transfer(address indexed from, address indexed to, uint256 value)', 'event AuthorizationUsed(address indexed authorizer, bytes32 indexed nonce)']);

function assertOffer(service: Service, required: PaymentRequired): PaymentRequirements {
  requireThat(required.x402Version === 2 && (!required.extensions || Object.keys(required.extensions).length === 0), 'unsupported x402 version or extensions');
  const offer = required.accepts.find(item => item.scheme === 'exact' && item.network === service.network && item.asset.toLowerCase() === service.asset.toLowerCase() && item.payTo.toLowerCase() === service.recipient.toLowerCase() && /^[1-9][0-9]*$/.test(item.amount) && BigInt(item.amount) <= BigInt(service.max_amount));
  requireThat(offer && (!offer.extra?.assetTransferMethod || offer.extra.assetTransferMethod === 'eip3009') && (!offer.extra?.paymentFlow || offer.extra.paymentFlow === 'authorization') && Number.isSafeInteger(offer.maxTimeoutSeconds) && offer.maxTimeoutSeconds > 0 && offer.maxTimeoutSeconds <= 3600, 'no qualified x402 offer matches configured terms');
  return structuredClone(offer);
}
export async function prepareX402(service: Service, p: Prepared, amount: string | undefined): Promise<void> {
  let required: PaymentRequired;
  const scheme = new ClientScheme({ address: p.wallet_address, signTypedData: async () => placeholder });
  if (service.mode === 'retail') {
    requireThat(amount && service.facilitator_url, 'retail x402 configuration incomplete');
    const token = scheme.findDefaultAsset(service.asset, service.network);
    requireThat(token && !token.assetTransferMethod, 'retail x402 requires a qualified EIP3009 default asset');
    const offer: PaymentRequirements = { scheme: 'exact', network: service.network, asset: service.asset, payTo: service.recipient, amount, maxTimeoutSeconds: 300, extra: { name: token.name, version: token.version } };
    required = { x402Version: 2, resource: { url: p.resource, description: service.name, mimeType: 'application/json' }, accepts: [offer] };
  } else if (service.transport === 'mcp') {
    let result: unknown;
    try { result = await callMcp(service, p.arguments); } catch (error) { result = error; }
    const response = object(result);
    let extracted = extractPaymentRequiredFromError(response);
    if (!extracted && response.structuredContent) extracted = extractPaymentRequiredFromError({ code: 402, data: response.structuredContent });
    if (!extracted && response.code === -32042) {
      const data = object(response.data); extracted = extractPaymentRequiredFromError({ code: 402, data: data.x402 ?? data });
    }
    requireThat(extracted, 'vendor did not return an x402 MCP challenge'); required = extracted;
  } else {
    const request = resolved(service, p.request);
    const response = await send(request.url, { method: request.method, body: request.body, headers: request.headers });
    try {
      requireThat(response.status === 402, 'vendor did not return a payment challenge');
      required = new x402HTTPClient(new x402Client()).getPaymentRequiredResponse(name => response.headers.get(name));
    } finally { await response.body?.cancel(); }
  }
  const resource = service.mode === 'retail' ? p.resource : service.transport === 'mcp' ? service.resource_url ?? p.request.url : p.request.url;
  requireThat(required.resource?.url === resource, 'x402 resource differs from configured vendor');
  const offer = assertOffer(service, required);
  const selected = { ...required, accepts: [offer] };
  let typed: unknown;
  const client = new x402Client().register(service.network, new ClientScheme({
    address: p.wallet_address,
    async signTypedData(data) { typed = JSON.parse(canonical(data)); return placeholder; },
  }));
  const payload = await client.createPaymentPayload(selected);
  requireThat(typed, 'SDK did not prepare an EIP712 authorization');
  const typedData = object(typed);
  requireThat(typedData.primaryType === 'TransferWithAuthorization', 'unsupported wallet authorization type');
  p.quote = { ...p.quote, offerDigest: hash({ required: selected, offer }), amount: offer.amount, expiresAt: Number(object(typedData.message).validBefore) };
  p.signing = { method: 'eth_signTypedData_v4', params: [p.wallet_address, canonical(typedData)], broadcasts: false };
  p.payment_required = selected;
  p.protocol_data = { required: selected, offer, typed_data: typedData, unsigned_payload: payload };
}

async function walletPayload(p: Prepared, proof: unknown): Promise<PaymentPayload> {
  const input = object(proof);
  const template = p.protocol_data.unsigned_payload as PaymentPayload;
  let payload: PaymentPayload;
  let typedData = p.protocol_data.typed_data as TypedDataDefinition;
  if (input.payment) {
    payload = structuredClone(input.payment) as PaymentPayload;
    requireThat(payload.x402Version === 2 && same(payload.accepted, template.accepted) && same(payload.resource, template.resource) && (!payload.extensions || Object.keys(payload.extensions).length === 0), 'wallet payment proof does not match this purchase');
    const auth = object(object(payload.payload).authorization);
    const current = BigInt(Math.floor(Date.now() / 1000));
    const offer = p.protocol_data.offer as PaymentRequirements;
    requireThat(Object.keys(auth).sort().join(',') === 'from,nonce,to,validAfter,validBefore,value'
      && String(auth.from).toLowerCase() === p.wallet_address.toLowerCase() && String(auth.to).toLowerCase() === p.quote.recipient.toLowerCase() && auth.value === p.quote.amount
      && typeof auth.nonce === 'string' && /^0x[0-9a-f]{64}$/i.test(auth.nonce)
      && typeof auth.validAfter === 'string' && /^(0|[1-9][0-9]*)$/.test(auth.validAfter) && BigInt(auth.validAfter) <= current
      && typeof auth.validBefore === 'string' && /^[1-9][0-9]*$/.test(auth.validBefore) && BigInt(auth.validBefore) > current && BigInt(auth.validBefore) <= current + BigInt(offer.maxTimeoutSeconds), 'wallet payment proof does not match this purchase');
    typedData = { ...typedData, message: auth } as TypedDataDefinition;
  } else {
    requireThat(typeof input.signature === 'string' && /^0x[0-9a-f]{130}$/i.test(input.signature), 'wallet payment proof does not match this purchase');
    payload = structuredClone(template); object(payload.payload).signature = input.signature;
  }
  const signature = object(payload.payload).signature;
  requireThat(typeof signature === 'string' && await verifyTypedData({ ...typedData, address: p.wallet_address, signature: signature as Hex }), 'wallet payment proof does not match this purchase');
  return payload;
}

async function verifySettlement(service: Service, p: Prepared, receipt: SettleResponse, payload: PaymentPayload): Promise<void> {
  requireThat(receipt.success && receipt.network === service.network && /^0x[0-9a-f]{64}$/i.test(receipt.transaction), 'vendor did not provide successful settlement evidence');
  await assertChain(service);
  const chainReceipt = await settledReceipt(service, receipt.transaction as Hex);
  requireThat(chainReceipt.status === 'success', 'chain settlement failed');
  const logs = parseEventLogs({ abi: transferAbi, logs: chainReceipt.logs.filter(log => log.address.toLowerCase() === service.asset.toLowerCase()) });
  const nonce = object(payload.payload).authorization;
  requireThat(logs.some(log => log.eventName === 'Transfer' && log.args.from.toLowerCase() === p.wallet_address.toLowerCase() && log.args.to.toLowerCase() === service.recipient.toLowerCase() && log.args.value === BigInt(p.quote.amount))
    && logs.some(log => log.eventName === 'AuthorizationUsed' && log.args.authorizer.toLowerCase() === p.wallet_address.toLowerCase() && log.args.nonce.toLowerCase() === String(object(nonce).nonce).toLowerCase()), 'chain settlement does not match the approved authorization');
}

export async function executeX402(service: Service, p: Prepared, proof: unknown): Promise<Execution> {
  const live = () => requireThat(Math.floor(Date.now() / 1000) < p.quote.expiresAt, 'payment quote expired');
  live();
  const payload = await walletPayload(p, proof);
  const request = assertRequest(service, p);
  // Reject a misconfigured/unavailable chain verifier before a new charge.
  await assertChain(service);
  let receipt: SettleResponse | null | undefined;
  let result: unknown = null;
  let fulfillment: Execution['fulfillment'] = 'not_started';
  if (service.mode === 'retail') {
    requireThat(service.facilitator_url, 'retail facilitator is not configured');
    const server = new x402ResourceServer(new HTTPFacilitatorClient({ url: service.facilitator_url })).register(service.network, new ServerScheme());
    await server.initialize();
    const offer = p.protocol_data.offer as PaymentRequirements;
    const verified = await server.verifyPayment(payload, offer);
    requireThat(verified.isValid && (!verified.payer || verified.payer.toLowerCase() === p.wallet_address.toLowerCase()), 'retail payment verification failed');
    live();
    receipt = await server.settlePayment(payload, offer);
  } else if (service.transport === 'mcp') {
    const response = await callMcp(service, p.arguments, { 'x402/payment': payload }, live);
    receipt = extractPaymentResponseFromMeta(response) as SettleResponse | undefined;
    result = response; fulfillment = response.isError ? 'failed' : 'succeeded';
  } else {
    const headers = new Headers(request.headers);
    const http = new x402HTTPClient(new x402Client());
    for (const [key, value] of Object.entries(http.encodePaymentSignatureHeader(payload))) headers.set(key, value);
    live();
    const response = await send(request.url, { method: request.method, body: request.body, headers });
    try {
      receipt = response.headers.has('payment-response') ? http.getPaymentSettleResponse(name => response.headers.get(name)) : null;
      // The settlement header may outlive an unreadable body. Retain it for
      // independent chain verification below; never retry the paid request.
      try { result = await body(response); fulfillment = response.ok ? 'succeeded' : 'failed'; }
      catch { result = null; fulfillment = 'uncertain'; }
    } finally { if (!response.bodyUsed) await response.body?.cancel(); }
  }
  requireThat(receipt, 'payment outcome is uncertain without a verified settlement');
  await verifySettlement(service, p, receipt, payload);
  return { receipt, settlement: { reference: receipt.transaction, amount: p.quote.amount }, result, fulfillment };
}
