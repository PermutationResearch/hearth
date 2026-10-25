import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createPurchase, requestDigest, type Quote } from '../src/purchase.ts';
import { retailPrice } from '../src/pricing.ts';

const request = { url: 'https://vendor.example/data', method: 'POST', body: '{"query":"hello"}' };
const quote: Quote = {
  protocol: 'x402', requestDigest: requestDigest(request), offerDigest: 'offer-a',
  network: 'eip155:8453', asset: 'usdc', recipient: 'vendor-a', amount: '10000', expiresAt: 200,
};
const permit = { purchaseId: 'purchase-a', requestDigest: quote.requestDigest, offerDigest: quote.offerDigest, maxAmount: '10000', expiresAt: 150 };

test('a changed quote cannot reach the signer', async () => {
  let signed = 0;
  const purchase = createPurchase(quote, async () => { signed++; return { fulfillment: 'returned', receipt: null, result: 'data' }; }, async () => {}, () => 100);
  await assert.rejects(purchase.execute({ ...permit, offerDigest: 'another-offer' }), /permit/);
  assert.equal(signed, 0);
  assert.equal(purchase.status(), 'quoted');
});

test('the caller authorization gate runs before credential creation', async () => {
  let signed = 0;
  const purchase = createPurchase(quote, async () => { signed++; return { fulfillment: 'returned', receipt: null, result: 'data' }; }, async () => { throw new Error('revoked'); }, () => 100);
  await assert.rejects(purchase.execute(permit), /revoked/);
  assert.equal(signed, 0);
});

test('a permit cannot exceed its authorized amount cap', async () => {
  let signed = 0;
  const purchase = createPurchase(quote, async () => { signed++; return { fulfillment: 'returned', receipt: null, result: 'data' }; }, async () => {}, () => 100);
  await assert.rejects(purchase.execute({ ...permit, maxAmount: '9999' }), /permit/);
  assert.equal(signed, 0);
});

test('a permit that expires while authorization waits never reaches the signer', async () => {
  let clock = 100;
  let signed = 0;
  const purchase = createPurchase(quote, async () => { signed++; return { fulfillment: 'returned', receipt: null, result: 'data' }; }, async () => { clock = 200; }, () => clock);
  await assert.rejects(purchase.execute(permit), /expired/);
  assert.equal(signed, 0);
});

test('one prepared purchase is submitted at most once, including after a lost response', async () => {
  let signed = 0;
  const purchase = createPurchase(quote, async () => { signed++; throw new Error('connection lost'); }, async () => {}, () => 100);
  await assert.rejects(purchase.execute(permit), /connection lost/);
  assert.equal(purchase.status(), 'uncertain');
  await assert.rejects(purchase.execute(permit), /already/);
  assert.equal(signed, 1);
});

test('parallel execution cannot sign twice after asynchronous authorization', async () => {
  let signed = 0;
  const purchase = createPurchase(quote, async () => { signed++; return { fulfillment: 'returned', receipt: null, result: 'data' }; }, async () => { await Promise.resolve(); }, () => 100);
  const results = await Promise.allSettled([purchase.execute(permit), purchase.execute(permit)]);
  assert.equal(results.filter(r => r.status === 'fulfilled').length, 1);
  assert.equal(signed, 1);
});

test('retail markup is exact at values beyond safe floating-point integers', () => {
  assert.equal(retailPrice('9007199254740993', 5000), '13510798882111490');
  assert.equal(retailPrice('10001', 1), '10003');
  assert.throws(() => retailPrice('1.1', 100), /atomic/);
});
