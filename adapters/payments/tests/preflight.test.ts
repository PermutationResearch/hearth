import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { runPreflight } from '../qualification/preflight.ts';
import { startPaymentFixture } from './helper-fixture.ts';

async function readOnlyRpc() {
  const calls: string[] = [];
  const requests: { method: string | undefined; path: string | undefined; body: string }[] = [];
  const controls = { wrongChain: false, missingToken: false };
  let merchantCalls = 0;
  let merchantStarted!: () => void;
  let merchantClosed!: () => void;
  const started = new Promise<void>(resolve => { merchantStarted = resolve; });
  const closed = new Promise<void>(resolve => { merchantClosed = resolve; });
  const server = createServer(async (request, response) => {
    if (request.url === '/merchant' || request.url === '/stalled') {
      merchantCalls++; merchantStarted();
      response.once('close', merchantClosed);
      if (request.url === '/merchant') { response.statusCode = 402; response.end('{}'); }
      return;
    }
    let body = ''; for await (const part of request) body += part.toString();
    requests.push({ method: request.method, path: request.url, body });
    if (!body) { response.statusCode = 400; response.end('{}'); return; }
    const input = JSON.parse(body) as { method: string; id: number };
    calls.push(input.method);
    const result = input.method === 'eth_chainId'
      ? controls.wrongChain ? '0x1' : request.url === '/tempo' ? '0xa5bf' : '0x14a34'
      : input.method === 'eth_getCode' ? controls.missingToken ? '0x' : '0x6001600055' : null;
    response.setHeader('content-type', 'application/json');
    response.end(JSON.stringify({ jsonrpc: '2.0', id: input.id, result }));
  });
  server.listen(0, '127.0.0.1'); await once(server, 'listening');
  const address = server.address(); assert.ok(address && typeof address !== 'string');
  return { url: `http://127.0.0.1:${address.port}`, calls, requests, controls, started, closed, merchantCalls: () => merchantCalls, close: () => new Promise<void>((resolve, reject) => { server.close(error => error ? reject(error) : resolve()); server.closeAllConnections(); }) };
}

test('preflight prepares all four flows without paid requests and omits private material', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const rpc = await readOnlyRpc(); t.after(() => rpc.close());
  const report = await runPreflight({ services: Object.values(fixture.services).map(service => ({ service: { ...service, rpc_url: `${rpc.url}/${service.protocol === 'mpp' ? 'tempo' : 'base'}` }, args: { query: 'unpaid qualification', private_probe_tag: 'do-not-record-this-argument' } })) }, { allowLoopback: true });
  assert.equal(report.status, 'prepared', JSON.stringify({ services: report.services, requests: rpc.requests }));
  assert.equal(report.wallet.kind, 'inert_sentinel');
  assert.equal(report.wallet.qualification, 'not_requested');
  assert.equal(report.services.length, 4);
  for (const item of report.services) {
    assert.equal(item.status, 'prepared');
    assert.equal(item.chain, 'matched');
    assert.equal(item.token_contract, 'present');
    assert.equal(item.settlement, 'not_requested');
    assert.equal(item.upstream_access, 'not_requested');
    assert.ok(item.quote);
    assert.equal(item.quote.amount, item.mode === 'retail' ? '15000' : '10000');
    assert.equal(item.signing?.method, item.protocol === 'mpp' ? 'eth_sendTransaction' : 'eth_signTypedData_v4');
  }
  for (const count of ['upstream', 'direct_x402', 'direct_mpp', 'x402_mcp', 'mpp_mcp', 'verify', 'settle', 'facilitator_requests'] as const) assert.equal(fixture.counts[count], 0, `${count} must remain untouched`);
  assert.deepEqual(new Set(rpc.calls), new Set(['eth_chainId', 'eth_getCode']));
  const output = JSON.stringify(report);
  for (const forbidden of ['prepared', 'protocol_data', 'payment_required', 'params', 'signature', 'authorization', 'Bearer hearth-test-upstream']) {
    assert.ok(!output.includes(`"${forbidden}":`), `${forbidden} must not be persisted`);
  }
  assert.ok(!output.includes('do-not-record-this-argument'));
  assert.ok(!output.includes('hearth-test-upstream'));
  for (const secret of Object.values(fixture.environment)) assert.ok(!output.includes(secret), 'resolved credentials must not appear');
});

test('wrong RPC network and missing token code each block before merchant preparation', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const rpc = await readOnlyRpc(); t.after(() => rpc.close());
  const input = { wallet_address: fixture.address, services: [{ service: { ...fixture.services.direct_x402, rpc_url: `${rpc.url}/base`, url: `${rpc.url}/merchant` }, args: {} }] };
  rpc.controls.wrongChain = true;
  const wrong = await runPreflight(input, { allowLoopback: true });
  assert.equal(wrong.status, 'blocked');
  assert.equal(wrong.services[0].error, 'rpc_network_mismatch');
  assert.equal(wrong.wallet.kind, 'supplied_public_address');
  assert.equal(wrong.wallet.qualification, 'not_requested');
  rpc.controls.wrongChain = false; rpc.controls.missingToken = true;
  const missing = await runPreflight(input, { allowLoopback: true });
  assert.equal(missing.status, 'blocked');
  assert.equal(missing.services[0].error, 'token_contract_missing');
  assert.equal(missing.services[0].quote, undefined);
  assert.equal(fixture.counts.direct_x402, 0);
  assert.equal(rpc.merchantCalls(), 0, 'invalid network/token cannot contact the merchant');
});

test('a malformed later manifest entry is rejected before any network calls', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const rpc = await readOnlyRpc(); t.after(() => rpc.close());
  await assert.rejects(runPreflight({ services: [
    { service: { ...fixture.services.direct_x402, rpc_url: `${rpc.url}/base` }, args: {} },
    { service: { ...fixture.services.direct_mpp, max_amount: '-1' }, args: {} },
  ] }, { allowLoopback: true }), /invalid preflight manifest/);
  assert.equal(rpc.calls.length, 0);
  await assert.rejects(runPreflight({ services: [
    { service: { ...fixture.services.direct_x402, rpc_url: `${rpc.url}/base` }, args: {} },
    { service: { ...fixture.services.direct_x402, id: 'credentialled-direct', headers_env: fixture.services.retail_x402.headers_env }, args: {} },
  ] }, { allowLoopback: true }), /invalid preflight manifest/);
  assert.equal(rpc.calls.length, 0, 'direct account credentials must be refused before every network call');
  await assert.rejects(runPreflight({ op: 'execute', services: [] }), /invalid preflight manifest/);
});


test('cancelling a stalled unpaid challenge closes its helper connection before completion', { timeout: 10_000 }, async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const rpc = await readOnlyRpc(); t.after(() => rpc.close());
  const controller = new AbortController();
  const pending = runPreflight({ services: [{ service: { ...fixture.services.direct_x402, rpc_url: `${rpc.url}/base`, url: `${rpc.url}/stalled` }, args: {} }] }, { allowLoopback: true, signal: AbortSignal.any([controller.signal, t.signal]) });
  try {
    await Promise.race([rpc.started, pending.then(report => { throw new Error(`preflight ended before merchant request: ${JSON.stringify({ services: report.services, requests: rpc.requests })}`); })]);
    controller.abort();
    const report = await pending;
    await rpc.closed;
    assert.equal(report.status, 'blocked');
    assert.equal(report.services[0].error, 'preparation_unavailable');
    assert.equal(fixture.counts.direct_x402, 0);
  } finally { controller.abort(); await pending; }
});
