import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from 'node:test';
import { decodePaymentRequiredHeader, encodePaymentRequiredHeader } from '@x402/core/http';
import { handleCommand } from '../src/helper.ts';
import { requestDigest } from '../src/purchase.ts';
import type { Prepared, Service } from '../src/helper-types.ts';
import { startPaymentFixture } from './helper-fixture.ts';

/** Observe real helper HTTP requests while the existing fixture owns signatures/RPC. */
async function startRequestVendor() {
  const fixture = await startPaymentFixture();
  const seen: { path: string; request_id: string | undefined; paid: boolean }[] = [];
  let url = '';
  const server = createServer(async (request, response) => {
    try {
      const path = request.url ?? '/';
      const id = request.headers['x-request-id'];
      seen.push({ path, request_id: typeof id === 'string' ? id : undefined, paid: !!request.headers['payment-signature'] || !!request.headers.authorization });
      const chunks: Buffer[] = [];
      for await (const chunk of request) chunks.push(Buffer.from(chunk));
      const headers = new Headers();
      for (const [key, value] of Object.entries(request.headers)) {
        if (typeof value === 'string' && !['host', 'content-length', 'connection'].includes(key)) headers.set(key, value);
      }
      const upstream = await fetch(`${fixture.url}${path}`, { method: request.method, headers, body: request.method === 'GET' ? undefined : Buffer.concat(chunks), redirect: 'manual' });
      for (const [key, value] of upstream.headers) response.setHeader(key, value);
      const challenge = upstream.headers.get('payment-required');
      if (challenge) {
        const required = decodePaymentRequiredHeader(challenge);
        required.resource = { ...required.resource, url: `${url}${path}` };
        response.setHeader('payment-required', encodePaymentRequiredHeader(required));
      }
      response.statusCode = upstream.status;
      response.end(Buffer.from(await upstream.arrayBuffer()));
    } catch {
      response.statusCode = 500;
      response.end('request fixture failed');
    }
  });
  try {
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const address = server.address();
    assert.ok(address && typeof address !== 'string');
    url = `http://127.0.0.1:${address.port}`;
  } catch (error) { await fixture.close(); throw error; }
  return {
    fixture, seen,
    service(key: keyof typeof fixture.services, header = 'X-Request-ID'): Service & { request_id_header: string } {
      const service = fixture.services[key];
      return { ...service, url: `${url}${new URL(service.url).pathname}`, request_id_header: header };
    },
    async close() {
      server.closeAllConnections();
      await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
      await fixture.close();
    },
  };
}

for (const protocol of ['x402', 'mpp'] as const) {
  test(`HTTP ${protocol} request identity survives quote persistence and its paid retry`, async t => {
    const vendor = await startRequestVendor(); t.after(() => vendor.close());
    const service = vendor.service(protocol === 'x402' ? 'direct_x402' : 'direct_mpp', 'x-rEqUeSt-Id');
    const id = randomUUID();
    const command = { op: 'prepare' as const, allow_loopback: true, purchase_id: id, service, wallet_address: vendor.fixture.address, arguments: { query: 'research' }, resource: 'https://hearth.test/mcp/purchase' };
    const value = await handleCommand(command);
    assert.equal(vendor.seen[0].request_id, id, 'the unpaid vendor request must carry the broker purchase UUID');
    assert.equal(new Headers(value.prepared.request.headers).get('x-request-id'), id, 'the public request identity is durable prepared material');
    assert.equal(value.quote.requestDigest, requestDigest({ ...value.prepared.request, headers: { 'content-type': 'application/json', 'X-Request-ID': id } }));
    const secondId = randomUUID();
    const second = await handleCommand({ ...command, purchase_id: secondId });
    assert.equal(vendor.seen[1].request_id, secondId);
    assert.notEqual(second.quote.requestDigest, value.quote.requestDigest, 'another purchase cannot share request identity');
    const restored = JSON.parse(JSON.stringify(value.prepared)) as Prepared;
    const proof = protocol === 'x402' ? { signature: await vendor.fixture.sign(restored) } : { transaction_hash: vendor.fixture.broadcast(restored.signing.params[0]) };
    const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: id, service, wallet_address: vendor.fixture.address, prepared: restored, proof });
    assert.equal(result.fulfillment, 'succeeded');
    assert.deepEqual(vendor.seen.map(item => item.request_id), [id, secondId, id], 'the paid request reuses the original ID without generating a replacement');
    assert.equal(vendor.seen.filter(item => item.paid).length, 1);
  });
}

test('retail fulfillment reuses its stored purchase request identity with operator credentials', async t => {
  const vendor = await startRequestVendor(); t.after(() => vendor.close());
  const service = vendor.service('retail_x402');
  const id = randomUUID();
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: id, service, wallet_address: vendor.fixture.address, arguments: {}, resource: 'https://hearth.test/mcp/retail' });
  assert.equal(vendor.seen.length, 0, 'an unpaid retail quote cannot invoke the upstream');
  const paid = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: id, service, wallet_address: vendor.fixture.address, prepared: prepared.prepared, proof: { signature: await vendor.fixture.sign(prepared.prepared) } });
  assert.equal(paid.fulfillment, 'not_started');
  const result = await handleCommand({ op: 'fulfill', allow_loopback: true, purchase_id: id, service, prepared: JSON.parse(JSON.stringify(prepared.prepared)) });
  assert.equal(result.fulfillment, 'succeeded');
  assert.deepEqual(vendor.seen.map(item => item.request_id), [id]);
});

test('changing the stored request ID is rejected before a paid vendor request', async t => {
  const vendor = await startRequestVendor(); t.after(() => vendor.close());
  const service = vendor.service('direct_x402');
  const id = randomUUID();
  const value = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: id, service, wallet_address: vendor.fixture.address, arguments: {}, resource: 'https://hearth.test/tool' });
  const prepared = JSON.parse(JSON.stringify(value.prepared)) as Prepared;
  prepared.request.headers = { 'X-Request-ID': randomUUID() };
  await assert.rejects(handleCommand({ op: 'execute', allow_loopback: true, purchase_id: id, service, wallet_address: vendor.fixture.address, prepared, proof: { signature: await vendor.fixture.sign(prepared) } }), /configured vendor request changed/);
  assert.equal(vendor.seen.filter(item => item.paid).length, 0);
});

test('operator credential headers cannot replace the generated identity with different casing', async t => {
  const vendor = await startRequestVendor(); t.after(() => vendor.close());
  const env = `HEARTH_REQUEST_ID_${randomUUID().replaceAll('-', '').toUpperCase()}`;
  process.env[env] = JSON.stringify({ 'x-REQUEST-id': 'operator-fixed-id' }); t.after(() => { delete process.env[env]; });
  const service = { ...vendor.service('direct_x402'), headers_env: env };
  await assert.rejects(handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: randomUUID(), service, wallet_address: vendor.fixture.address, arguments: {}, resource: 'https://hearth.test/tool' }), /request ID header is reserved/);
  assert.equal(vendor.seen.length, 0, 'a header collision fails before any vendor request');
});

test('request identity configuration permits only the fixed HTTP header and UUID purchase IDs', async t => {
  const vendor = await startRequestVendor(); t.after(() => vendor.close());
  const command = { op: 'prepare' as const, allow_loopback: true, purchase_id: randomUUID(), service: vendor.service('direct_x402'), wallet_address: vendor.fixture.address, arguments: {}, resource: 'https://hearth.test/tool' };
  for (const header of ['', 'Authorization', 'X-Request-ID\r\nInjected', 'X'.repeat(1024)]) {
    await assert.rejects(handleCommand({ ...command, service: { ...command.service, request_id_header: header } }), /unsupported vendor request ID header/);
  }
  await assert.rejects(handleCommand({ ...command, service: { ...command.service, transport: 'mcp', tool_name: 'data' } }), /unsupported vendor request ID header/);
  await assert.rejects(handleCommand({ ...command, purchase_id: 'not-a-uuid' }), /vendor request ID requires a purchase UUID/);
  assert.equal(vendor.seen.length, 0);
});

test('services without request identity configuration retain their original prepared request shape', async t => {
  const vendor = await startRequestVendor(); t.after(() => vendor.close());
  const service = { ...vendor.fixture.services.direct_x402 };
  const value = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'legacy-fixture-identity', service, wallet_address: vendor.fixture.address, arguments: {}, resource: 'https://hearth.test/tool' });
  assert.equal(Object.hasOwn(service, 'request_id_header'), false);
  assert.equal(Object.hasOwn(value.prepared.request, 'headers'), false);
});
