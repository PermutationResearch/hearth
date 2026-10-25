import assert from 'node:assert/strict';
import { test } from 'node:test';
import { x402Client } from '@x402/core/client';
import { encodePaymentRequiredHeader, decodePaymentSignatureHeader, encodePaymentResponseHeader } from '@x402/core/http';
import { ExactEvmScheme } from '@x402/evm/exact/client';
import { createPaymentRequiredError, extractPaymentFromMeta, attachPaymentResponseToMeta } from '@x402/mcp';
import type { PaymentRequired } from '@x402/core/types';
import { generatePrivateKey, privateKeyToAccount } from 'viem/accounts';
import { Challenge, Credential, Method, Receipt } from 'mppx';
import { Mppx } from 'mppx/client';
import { Methods } from 'mppx/tempo';
import { probeX402, prepareX402Mcp } from '../src/x402.ts';
import { probeMpp, prepareMppMcp } from '../src/mpp.ts';
import type { PreparedPurchase } from '../src/purchase.ts';

const vendorRequest = { url: 'https://vendor.example/data', method: 'POST', body: '{"query":"hello"}' };
const asset = '0x036CbD53842c5426634e7929541eC2318f3dCF7e';
const recipient = '0x1111111111111111111111111111111111111111';
const xPolicy = { network: 'eip155:84532', asset, recipient, maxAmount: '20000' };
const xRequired: PaymentRequired = { x402Version: 2, resource: { url: vendorRequest.url, description: 'fixture', mimeType: 'application/json' }, accepts: [{ scheme: 'exact', network: xPolicy.network as `eip155:${string}`, asset, amount: '10000', payTo: recipient, maxTimeoutSeconds: 60, extra: { name: 'USDC', version: '2' } }] };
const xReceipt = { success: true, transaction: `0x${'1'.repeat(64)}`, network: xPolicy.network as `eip155:${string}` };

function permit(p: PreparedPurchase) { return { purchaseId: 'fixture-purchase', requestDigest: p.quote.requestDigest, offerDigest: p.quote.offerDigest, maxAmount: p.quote.amount, expiresAt: p.quote.expiresAt }; }
function signer(beforeSign?: () => Promise<void>) {
  const account = privateKeyToAccount(generatePrivateKey());
  let signed = 0;
  const client = new x402Client().register(xPolicy.network as `eip155:${string}`, new ExactEvmScheme({
    address: account.address,
    signTypedData: async params => { signed++; await beforeSign?.(); return account.signTypedData(params); },
  }));
  return { client, signed: () => signed };
}

test('official x402 exact HTTP flow probes without signing and pays only the approved request', async () => {
  const s = signer();
  let calls = 0;
  const send: typeof fetch = async (_url, init) => {
    calls++;
    const header = new Headers(init?.headers).get('payment-signature');
    if (!header) return new Response(null, { status: 402, headers: { 'payment-required': encodePaymentRequiredHeader(xRequired) } });
    const payload = decodePaymentSignatureHeader(header);
    assert.equal(payload.accepted.amount, '10000');
    assert.equal(payload.accepted.payTo, recipient);
    assert.equal(init?.body, vendorRequest.body);
    return new Response('paid fixture data', { headers: { 'payment-response': encodePaymentResponseHeader(xReceipt) } });
  };
  const p = await probeX402(vendorRequest, s.client, xPolicy, async () => {}, send);
  assert.equal(s.signed(), 0);
  const result = await p.execute(permit(p));
  assert.equal(s.signed(), 1);
  assert.equal(calls, 2);
  assert.equal(result.result, 'paid fixture data');
  assert.equal(result.fulfillment, 'returned');
  assert.deepEqual(result.receipt, xReceipt);
});

test('official x402 MCP metadata carries payment and merchant receipt', async () => {
  const s = signer();
  const resource = 'mcp://tool/data';
  const required = { ...xRequired, resource: { ...xRequired.resource, url: resource } };
  const p = prepareX402Mcp(vendorRequest, { name: 'data', arguments: { query: 'hello' } }, createPaymentRequiredError(required), s.client, { ...xPolicy, resource }, async () => {}, async params => {
    const payment = extractPaymentFromMeta(params);
    assert.equal(payment?.accepted.amount, '10000');
    return attachPaymentResponseToMeta({ content: [{ type: 'text', text: 'MCP data' }] }, xReceipt);
  });
  assert.equal(s.signed(), 0);
  const result = await p.execute(permit(p));
  assert.equal(s.signed(), 1);
  assert.deepEqual(result.receipt, xReceipt);
});

test('x402 MCP rejects a challenge for a different configured resource before signing', () => {
  const s = signer();
  assert.throws(() => prepareX402Mcp(vendorRequest, { name: 'data' }, createPaymentRequiredError(xRequired), s.client, { ...xPolicy, resource: 'mcp://tool/another' }, async () => {}, async () => ({ content: [] })), /resource/);
  assert.equal(s.signed(), 0);
});

test('x402 wallet delay crossing expiry cannot send a signed payment', async () => {
  let clock = 100;
  const s = signer(async () => { clock = 200; });
  let calls = 0;
  const send: typeof fetch = async () => { calls++; return new Response(null, { status: 402, headers: { 'payment-required': encodePaymentRequiredHeader(xRequired) } }); };
  const p = await probeX402(vendorRequest, s.client, xPolicy, async () => {}, send, () => clock);
  await assert.rejects(p.execute(permit(p)), /expired/);
  assert.equal(s.signed(), 1);
  assert.equal(calls, 1);
});

test('x402 revocation during wallet signing prevents the paid send', async () => {
  let active = true;
  const s = signer(async () => { active = false; });
  let calls = 0;
  const send: typeof fetch = async () => { calls++; return new Response(null, { status: 402, headers: { 'payment-required': encodePaymentRequiredHeader(xRequired) } }); };
  const p = await probeX402(vendorRequest, s.client, xPolicy, async () => { if (!active) throw new Error('revoked'); }, send);
  await assert.rejects(p.execute(permit(p)), /revoked/);
  assert.equal(s.signed(), 1);
  assert.equal(calls, 1);
});

const mPolicy = { chainId: 4217, asset, recipient, maxAmount: '20000' };
const challenge = Challenge.from({ id: 'fixture-challenge', realm: 'vendor.example', method: 'tempo', intent: 'charge', expires: new Date(Date.now() + 60_000).toISOString(), request: { amount: '10000', currency: asset, recipient, methodDetails: { chainId: 4217 } } });
const receipt = { status: 'success' as const, method: 'tempo', reference: 'fixture-reference', timestamp: new Date().toISOString() };

function mMethod(beforeCreate?: () => Promise<void>) {
  let created = 0;
  const method = Method.toClient(Methods.charge, { async createCredential({ challenge }) {
    created++;
    await beforeCreate?.();
    return Credential.serialize({ challenge, payload: { type: 'hash', hash: `0x${'2'.repeat(64)}` } });
  } });
  return { method, created: () => created };
}

test('official MPP HTTP transport separates prepare and credential creation', async () => {
  const m = mMethod();
  const send: typeof fetch = async (_url, init) => {
    const header = new Headers(init?.headers).get('authorization');
    if (!header) return new Response(null, { status: 402, headers: { 'www-authenticate': Challenge.serialize(challenge) } });
    assert.equal(Credential.deserialize(header).challenge.id, challenge.id);
    return new Response('MPP data', { headers: { 'payment-receipt': Receipt.serialize(receipt) } });
  };
  const client = Mppx.create({ methods: [m.method], polyfill: false, fetch: send });
  const p = await probeMpp(vendorRequest, client, mPolicy, async () => {});
  assert.equal(m.created(), 0);
  const result = await p.execute(permit(p));
  assert.equal(m.created(), 1);
  assert.equal(result.result, 'MPP data');
  assert.deepEqual(result.receipt, receipt);
});

test('official MPP MCP transport handles JSON-RPC payment errors and receipt metadata', async () => {
  const m = mMethod();
  const args = { jsonrpc: '2.0' as const, id: 1, method: 'tools/call', params: { name: 'data', arguments: { query: 'hello' } } };
  const response = { jsonrpc: '2.0' as const, id: 1, error: { code: -32042, message: 'Payment required', data: { httpStatus: 402, challenges: [challenge] } } };
  const p = await prepareMppMcp(vendorRequest, args, response, [m.method], mPolicy, async () => {}, async paid => {
    assert.ok(paid.params?._meta?.['org.paymentauth/credential']);
    return { jsonrpc: '2.0', id: 1, result: { content: [{ type: 'text', text: 'MPP MCP data' }], _meta: { 'org.paymentauth/receipt': { ...receipt, challengeId: challenge.id } } } };
  });
  assert.equal(m.created(), 0);
  const result = await p.execute(permit(p));
  assert.equal(m.created(), 1);
  assert.deepEqual(result.receipt, { ...receipt, challengeId: challenge.id });
});

test('MPP revocation during credential creation prevents the paid send', async () => {
  let active = true;
  const m = mMethod(async () => { active = false; });
  let calls = 0;
  const client = Mppx.create({ methods: [m.method], polyfill: false, fetch: async () => {
    calls++;
    return new Response(null, { status: 402, headers: { 'www-authenticate': Challenge.serialize(challenge) } });
  } });
  const p = await probeMpp(vendorRequest, client, mPolicy, async () => { if (!active) throw new Error('revoked'); });
  await assert.rejects(p.execute(permit(p)), /revoked/);
  assert.equal(m.created(), 1);
  assert.equal(calls, 1);
});

test('replacement payment challenge is returned as failure without another signature', async () => {
  const s = signer();
  let calls = 0;
  const send: typeof fetch = async () => {
    calls++;
    return new Response(null, { status: 402, headers: { 'payment-required': encodePaymentRequiredHeader(xRequired) } });
  };
  const p = await probeX402(vendorRequest, s.client, xPolicy, async () => {}, send);
  const result = await p.execute(permit(p));
  assert.equal(result.fulfillment, 'failed');
  assert.equal(s.signed(), 1);
  assert.equal(calls, 2);
});

test('MPP session payment is unavailable until its funding and settlement path is qualified', async () => {
  const m = mMethod();
  const sessionChallenge = Challenge.from({ ...challenge, intent: 'session' });
  const response = { error: { code: -32042, message: 'Payment required', data: { httpStatus: 402, challenges: [sessionChallenge] } } };
  await assert.rejects(prepareMppMcp(vendorRequest, { method: 'tools/call', params: { name: 'data' } }, response, [m.method], mPolicy, async () => {}, async () => { throw new Error('must not execute'); }));
  assert.equal(m.created(), 0);
});

function unreadResponse(status: number, headers: Record<string, string>) {
  let cancelled = false;
  const body = new ReadableStream<Uint8Array>({
    start(controller) { controller.enqueue(new TextEncoder().encode('unread vendor body')); },
    cancel() { cancelled = true; },
  });
  return { response: new Response(body, { status, headers }), cancelled: () => cancelled };
}

test('x402 cancels the response body when its challenge header is malformed', async () => {
  const s = signer();
  const vendor = unreadResponse(402, { 'payment-required': 'malformed' });
  let calls = 0;
  try {
    await assert.rejects(probeX402(vendorRequest, s.client, xPolicy, async () => {}, async () => { calls++; return vendor.response; }));
    assert.equal(vendor.cancelled(), true);
    assert.equal(s.signed(), 0);
    assert.equal(calls, 1);
  } finally {
    if (!vendor.response.bodyUsed) await vendor.response.body?.cancel();
  }
});

test('MPP cancels the response body when challenge preparation fails', async () => {
  const m = mMethod();
  const vendor = unreadResponse(402, { 'www-authenticate': 'Payment malformed' });
  let calls = 0;
  const client = Mppx.create({ methods: [m.method], polyfill: false, fetch: async () => { calls++; return vendor.response; } });
  try {
    await assert.rejects(probeMpp(vendorRequest, client, mPolicy, async () => {}));
    assert.equal(vendor.cancelled(), true);
    assert.equal(m.created(), 0);
    assert.equal(calls, 1);
  } finally {
    if (!vendor.response.bodyUsed) await vendor.response.body?.cancel();
  }
});

test('x402 cancels the paid response body when its receipt header is malformed', async () => {
  const s = signer();
  const vendor = unreadResponse(200, { 'payment-response': 'malformed' });
  let calls = 0;
  const send: typeof fetch = async () => ++calls === 1
    ? new Response(null, { status: 402, headers: { 'payment-required': encodePaymentRequiredHeader(xRequired) } })
    : vendor.response;
  try {
    const p = await probeX402(vendorRequest, s.client, xPolicy, async () => {}, send);
    await assert.rejects(p.execute(permit(p)));
    assert.equal(vendor.cancelled(), true);
    assert.equal(s.signed(), 1);
    assert.equal(calls, 2);
    assert.equal(p.status(), 'uncertain');
  } finally {
    if (!vendor.response.bodyUsed) await vendor.response.body?.cancel();
  }
});

test('MPP cancels the paid response body when its receipt header is malformed', async () => {
  const m = mMethod();
  const vendor = unreadResponse(200, { 'payment-receipt': 'malformed' });
  let calls = 0;
  const client = Mppx.create({ methods: [m.method], polyfill: false, fetch: async () => ++calls === 1
    ? new Response(null, { status: 402, headers: { 'www-authenticate': Challenge.serialize(challenge) } })
    : vendor.response });
  try {
    const p = await probeMpp(vendorRequest, client, mPolicy, async () => {});
    await assert.rejects(p.execute(permit(p)));
    assert.equal(vendor.cancelled(), true);
    assert.equal(m.created(), 1);
    assert.equal(calls, 2);
    assert.equal(p.status(), 'uncertain');
  } finally {
    if (!vendor.response.bodyUsed) await vendor.response.body?.cancel();
  }
});
