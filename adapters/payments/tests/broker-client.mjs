// Real SDK/HTTP test peer with an ephemeral wallet and local chain fixtures only.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';
import { x402Client } from '@x402/core/client';
import { parsePaymentRequired } from '@x402/core/schemas';
import { ExactEvmScheme } from '@x402/evm/exact/client';
import { attachPaymentToMeta, extractPaymentRequiredFromError } from '@x402/mcp';
import { Transport } from 'mppx/client';
import { startPaymentFixture } from './helper-fixture.ts';

const fixture = await startPaymentFixture();
const services = Object.values(fixture.services);
const snapshot = () => structuredClone(fixture.counts);
const reply = value => process.stdout.write(JSON.stringify(value) + '\n');
reply({ ready: true, address: fixture.address, services, environment: fixture.environment });

async function api(context, method, path, body, credentials = { authorization: `Bearer ${context.token}` }) {
  const response = await fetch(`${context.control_url}${path}`, {
    method, headers: { ...credentials, 'content-type': 'application/json' },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }), signal: AbortSignal.timeout(75_000),
  });
  return { status: response.status, value: await response.json() };
}
// Approving is the person's decision, which control takes only from their
// browser session: its cookie, Origin and CSRF headers, from the Rust side.
const approve = (context, id) =>
  api(context, 'POST', `/api/v1/purchases/${id}/approve`, {}, Object.fromEntries(context.browser_headers));
function wallet(context, service) {
  const id = context.wallets[service.network.slice(7)];
  assert.ok(id, `missing linked fixture wallet for ${service.network}`);
  return id;
}

async function browserPurchases(context) {
  const catalog = await api(context, 'GET', '/api/v1/payment-services');
  assert.equal(catalog.status, 200);
  assert.equal(catalog.value.available, true);
  const completed = [];
  for (const service of services) {
    const request = { id: randomUUID(), service_id: service.id, wallet_id: wallet(context, service), arguments: { query: 'browser e2e' } };
    const path = `/api/v1/threads/${context.thread}/purchases`;
    const quoted = await api(context, 'POST', path, request);
    assert.equal(quoted.status, 200, JSON.stringify(quoted.value));
    assert.equal(quoted.value.state, 'quoted', JSON.stringify(quoted.value));
    assert.equal(quoted.value.signing, null);
    const beforeRetry = snapshot();
    const repeated = await api(context, 'POST', path, request);
    assert.equal(repeated.status, 200);
    assert.equal(repeated.value.id, quoted.value.id);
    assert.deepEqual(snapshot(), beforeRetry, 'quote retries must not probe the vendor again');
    const approved = await approve(context, request.id);
    assert.equal(approved.status, 200, JSON.stringify(approved.value));
    assert.deepEqual(approved.value.quote, quoted.value.quote, 'consent is for the immutable quote');
    const instruction = approved.value.signing;
    assert.ok(instruction, JSON.stringify(approved.value));
    let proof;
    if (service.protocol === 'x402') {
      assert.equal(instruction.method, 'eth_signTypedData_v4');
      assert.equal(instruction.broadcasts, false);
      proof = { signature: await fixture.account.signTypedData(JSON.parse(instruction.params[1])) };
    } else {
      assert.equal(instruction.method, 'eth_sendTransaction');
      assert.equal(instruction.broadcasts, true);
      assert.equal(approved.value.state, 'submitted', 'broadcast must be armed before the wallet opens');
      const retried = await approve(context, request.id);
      assert.equal(retried.value.signing, null, 'an armed wallet action cannot be offered twice');
      proof = { transaction_hash: await fixture.broadcast(instruction.params[0]) };
    }
    const result = await api(context, 'POST', `/api/v1/purchases/${request.id}/submit`, { proof });
    assert.equal(result.status, 200, JSON.stringify(result.value));
    assert.equal(result.value.state, 'completed', JSON.stringify(result.value));
    assert.ok(result.value.receipt, 'successful payment must have a receipt');
    assert.notEqual(result.value.result, null, 'successful fulfillment has a durable result');
    if (service.mode === 'retail') {
      assert.equal(result.value.retail.wholesale_amount, service.wholesale_amount);
      assert.equal(BigInt(result.value.retail.retail_amount) - BigInt(result.value.retail.wholesale_amount), BigInt(result.value.retail.margin_amount));
    } else assert.equal(result.value.retail, null, 'direct vendor payment has no Hearth markup');
    const beforePaidRetry = snapshot();
    const replay = await api(context, 'POST', `/api/v1/purchases/${request.id}/submit`, { proof });
    assert.equal(replay.status, 200, JSON.stringify(replay.value));
    assert.deepEqual(replay.value.result, result.value.result);
    assert.deepEqual(snapshot(), beforePaidRetry, 'paid retry cannot repeat settlement or fulfillment');
    const changed = await api(context, 'POST', path, { ...request, arguments: { query: 'changed after consent' } });
    assert.ok([400, 403, 409].includes(changed.status), JSON.stringify(changed.value));
    assert.deepEqual(snapshot(), beforePaidRetry);
    completed.push({ id: request.id, service_id: service.id, protocol: service.protocol, mode: service.mode, amount: result.value.quote.amount });
  }
  const restored = await api(context, 'GET', `/api/v1/threads/${context.thread}/purchases`);
  assert.equal(restored.status, 200);
  for (const item of completed) assert.ok(restored.value.purchases.some(p => p.id === item.id && p.state === 'completed'));
  return { completed, counts: snapshot() };
}

async function publicMcp(context) {
  const client = new Client({ name: 'hearth-paid-mcp-e2e', version: '1.0.0' });
  const transport = new StreamableHTTPClientTransport(new URL(`${context.control_url}/mcp/${context.thread}`), {
    requestInit: { headers: { authorization: `Bearer ${context.token}` } },
  });
  const completed = [];
  try {
    await client.connect(transport);
    const tools = await client.listTools();
    for (const service of services) {
      assert.ok(tools.tools.some(tool => tool.name === service.id), `missing tool ${service.id}`);
      const args = { purchase_id: randomUUID(), wallet_id: wallet(context, service), arguments: { query: 'official MCP e2e' } };
      const awaiting = await client.callTool({ name: service.id, arguments: args });
      assert.equal(awaiting.isError, true, 'no payment challenge before the person approves');
      assert.equal(awaiting._meta?.['hearth/purchase_state'], 'quoted', JSON.stringify(awaiting));
      const approved = await approve(context, args.purchase_id);
      assert.equal(approved.status, 200, JSON.stringify(approved.value));
      let unpaid;
      try { unpaid = { result: await client.callTool({ name: service.id, arguments: args }) }; }
      catch (error) { unpaid = { error: { code: error.code, message: error.message, data: error.data } }; }
      let paidArgs;
      if (service.protocol === 'x402') {
        const parsed = unpaid.result?.structuredContent ? parsePaymentRequired(unpaid.result.structuredContent) : null;
        const required = parsed?.success ? parsed.data : extractPaymentRequiredFromError(unpaid.error);
        assert.ok(required, 'official x402 client must recognize the MCP challenge');
        const payer = new x402Client().register(service.network, new ExactEvmScheme(fixture.account));
        paidArgs = attachPaymentToMeta({ name: service.id, arguments: args }, await payer.createPaymentPayload(required));
      } else {
        const mpp = Transport.mcp();
        const challenges = await mpp.getChallenges(unpaid);
        assert.equal(challenges.length, 1, 'official MPP transport must recognize the challenge');
        const credential = await fixture.payMppChallenge(challenges[0]);
        paidArgs = mpp.setCredential({ method: 'tools/call', params: { name: service.id, arguments: args } }, credential, { challenge: challenges[0] }).params;
      }
      const paid = await client.callTool(paidArgs);
      assert.notEqual(paid.isError, true, JSON.stringify(paid));
      const meta = paid._meta ?? {};
      assert.ok(service.protocol === 'x402' ? meta['x402/payment-response'] : meta['org.paymentauth/receipt'], 'paid MCP result must carry an official receipt');
      const beforeReplay = snapshot();
      const replay = await client.callTool(paidArgs);
      assert.deepEqual(replay, paid, 'MCP retry returns its durable result');
      assert.deepEqual(snapshot(), beforeReplay, 'MCP retry cannot charge or fulfill again');
      const changed = await client.callTool({ ...paidArgs, arguments: { ...args, arguments: { query: 'tampered' } } }).catch(() => ({ isError: true }));
      assert.equal(changed.isError, true, 'changed arguments cannot reuse a paid identity');
      assert.deepEqual(snapshot(), beforeReplay);
      completed.push({ id: args.purchase_id, service_id: service.id, protocol: service.protocol });
    }
  } finally { await client.close(); }
  return { completed, counts: snapshot() };
}

const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
try {
  for await (const line of input) {
    try {
      const command = JSON.parse(line);
      if (command.op === 'close') { reply({ ok: true }); break; }
      if (command.op === 'ownership_proof') {
        reply({ ok: true, value: { signature: await fixture.account.signMessage({ message: command.message }) } });
        continue;
      }
      const value = command.op === 'browser' ? await browserPurchases(command) : command.op === 'mcp' ? await publicMcp(command) : (() => { throw new Error('unknown test operation'); })();
      reply({ ok: true, value });
    } catch (error) { reply({ ok: false, error: `${error.name}: ${error.message}`.slice(0, 1600) }); }
  }
} finally { input.close(); await fixture.close(); }
