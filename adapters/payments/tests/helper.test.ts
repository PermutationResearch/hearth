import assert from 'node:assert/strict';
import { test } from 'node:test';
import { generatePrivateKey, privateKeyToAccount } from 'viem/accounts';
import { handleCommand } from '../src/helper.ts';
import { startPaymentFixture } from './helper-fixture.ts';
import type { PrepareCommand, Prepared } from '../src/helper-types.ts';
import { canonical } from '../src/helper-types.ts';
import { x402Client } from '@x402/core/client';
import { ExactEvmScheme } from '@x402/evm/exact/client';
import type { PaymentRequired } from '@x402/core/types';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { Transport } from 'mppx/client';
import type { Challenge } from 'mppx';

const account = privateKeyToAccount(generatePrivateKey());
const service = {
  id: 'research', name: 'Research', mode: 'retail', protocol: 'x402', network: 'eip155:84532',
  asset: '0x036CbD53842c5426634e7929541eC2318f3dCF7e', recipient: '0x1111111111111111111111111111111111111111',
  max_amount: '15000', wholesale_amount: '10000', markup_basis_points: 5000,
  url: 'http://127.0.0.1:1/data', transport: 'http', rpc_url: 'http://127.0.0.1:1/rpc', facilitator_url: 'http://127.0.0.1:1/facilitator',
} as const;

test('foreground prepare returns a durable exact EIP712 handoff without contacting upstream', async () => {
  const command: PrepareCommand & { allow_loopback: boolean } = { op: 'prepare', allow_loopback: true, purchase_id: 'fixture-purchase', service, wallet_address: account.address, arguments: { query: 'research' }, resource: 'https://hearth.test/mcp/research' };
  const value = await handleCommand(command);
  assert.equal(value.quote.amount, '15000');
  assert.equal(value.signing.method, 'eth_signTypedData_v4');
  assert.equal(value.signing.broadcasts, false);
  const typedData = JSON.parse(String(value.signing.params[1]));
  assert.equal(typedData.message.value, '15000');
  assert.equal(typedData.message.from.toLowerCase(), account.address.toLowerCase());
  assert.equal(typedData.message.to.toLowerCase(), service.recipient.toLowerCase());
  assert.equal(typedData.domain.verifyingContract.toLowerCase(), service.asset.toLowerCase());
  assert.equal(value.retail?.margin_amount, '5000');
  assert.ok(JSON.parse(JSON.stringify(value.prepared)));
});

test('a signature for another wallet is rejected before facilitator or vendor effects', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const service = fixture.services.retail_x402;
  const command: PrepareCommand & { allow_loopback: boolean } = { op: 'prepare', allow_loopback: true, purchase_id: 'fixture-purchase', service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/tool' };
  const value = await handleCommand(command);
  const typedData = JSON.parse(String(value.signing.params[1]));
  const stranger = privateKeyToAccount(generatePrivateKey());
  const signature = await stranger.signTypedData(typedData);
  await assert.rejects(handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'fixture-purchase', service, wallet_address: fixture.address, prepared: value.prepared, proof: { signature } }));
  assert.equal(fixture.counts.rpc, 0, 'the linked-wallet proof is checked before any external operation');
  assert.equal(fixture.counts.facilitator_requests, 0);
});

for (const key of ['direct_x402', 'retail_x402', 'direct_mpp', 'retail_mpp'] as const) {
  test(`${key} foreground flow verifies settlement independently and keeps retail fulfillment separate`, async t => {
    const fixture = await startPaymentFixture(); t.after(() => fixture.close());
    const selected = fixture.services[key];
    const command: PrepareCommand & { allow_loopback: boolean } = { op: 'prepare', allow_loopback: true, purchase_id: `purchase-${key}`, service: selected, wallet_address: fixture.address, arguments: { query: 'research' }, resource: 'https://hearth.test/mcp/purchase' };
    const prepared = await handleCommand(command);
    assert.equal(fixture.counts.upstream, 0, 'an unpaid quote cannot reach the retail upstream');
    assert.equal(prepared.quote.amount, key.startsWith('retail') ? '15000' : '10000');
    const restored = JSON.parse(canonical(prepared.prepared)) as Prepared;
    const proof = selected.protocol === 'x402' ? { signature: await fixture.sign(restored) } : { transaction_hash: fixture.broadcast(restored.signing.params[0]) };
    const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: command.purchase_id, service: selected, wallet_address: fixture.address, prepared: restored, proof });
    assert.equal(result.settlement.amount, prepared.quote.amount);
    assert.match(result.settlement.reference, /^0x[0-9a-f]{64}$/i);
    assert.ok(fixture.counts.rpc >= 2, 'merchant JSON is not treated as chain settlement');
    if (selected.mode === 'retail') {
      assert.equal(result.fulfillment, 'not_started');
      assert.equal(fixture.counts.upstream, 0, 'settlement must be committed in Rust before fulfillment');
      const fulfilled = await handleCommand({ op: 'fulfill', allow_loopback: true, purchase_id: command.purchase_id, service: selected, prepared: restored });
      assert.equal(fulfilled.fulfillment, 'succeeded');
      assert.equal(fixture.counts.upstream, 1);
    } else assert.equal(result.fulfillment, 'succeeded');
  });
}

test('an official external x402 SDK client may choose its own nonce while preserving frozen terms', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const selected = fixture.services.retail_x402;
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'external-sdk', service: selected, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/tool' });
  const client = new x402Client().register(selected.network, new ExactEvmScheme(fixture.account));
  const payment = await client.createPaymentPayload(prepared.payment_required as PaymentRequired);
  const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'external-sdk', service: selected, wallet_address: fixture.address, prepared: prepared.prepared, proof: { payment } });
  assert.equal(result.fulfillment, 'not_started');
  assert.equal(fixture.counts.settle, 1);
});

test('official MPP MCP credential objects are verified against the stored retail challenge', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const service = fixture.services.retail_mpp;
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'external-mpp', service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
  const challenge = (prepared.payment_required as { challenges: Challenge.Challenge[] }).challenges[0];
  const serialized = fixture.payMppChallenge(challenge);
  const request = Transport.mcp().setCredential({ method: 'tools/call', params: { name: 'retail-mpp', arguments: {} } }, serialized);
  const credential = request.params?._meta?.['org.paymentauth/credential'];
  assert.equal(typeof credential, 'object');
  const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'external-mpp', service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { credential } });
  assert.equal(result.fulfillment, 'not_started');
  assert.equal((result.receipt as { challengeId: string }).challengeId, challenge.id);
});

test('an MPP payment broadcast after quote expiry is accounted without an expired paid vendor retry', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const selected = fixture.services.direct_mpp;
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'late-popup', service: selected, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/tool' });
  const transaction_hash = fixture.broadcast(prepared.signing.params[0]);
  prepared.prepared.quote.expiresAt = Math.floor(Date.now() / 1000) - 1;
  const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'late-popup', service: selected, wallet_address: fixture.address, prepared: prepared.prepared, proof: { transaction_hash } });
  assert.equal(result.fulfillment, 'failed');
  assert.equal(result.settlement.reference, transaction_hash);
  assert.equal(fixture.counts.direct_mpp, 0);
});

for (const change of ['missing', 'rotated'] as const) {
  test(`verified MPP settlement survives ${change} vendor credentials without invoking the vendor`, async t => {
    const fixture = await startPaymentFixture(); t.after(() => fixture.close());
    const headers_env = fixture.services.retail_mpp.headers_env!;
    process.env[headers_env] = JSON.stringify({ 'x-vendor-key': 'fixture-original' });
    const service = { ...fixture.services.direct_mpp, headers_env };
    const purchase_id = `mpp-credentials-${change}`;
    const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
    const transaction_hash = fixture.broadcast(prepared.signing.params[0]);
    if (change === 'missing') delete process.env[headers_env];
    else process.env[headers_env] = JSON.stringify({ 'x-vendor-key': 'fixture-rotated' });
    await assert.doesNotReject(async () => {
      const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { transaction_hash } });
      assert.equal(result.fulfillment, 'failed', 'request resolution fails before any vendor invocation');
      assert.equal(result.result, null);
      assert.equal(result.settlement.reference, transaction_hash);
      assert.equal((result.receipt as { reference: string }).reference, transaction_hash);
    }, 'request configuration changes cannot erase verified payment evidence');
    assert.ok(fixture.counts.rpc >= 2);
    assert.equal(fixture.counts.direct_mpp, 0);
  });
}

for (const failure of ['oversized', 'reset'] as const) {
  test(`x402 receipt survives ${failure} body failure only after independent settlement verification`, async t => {
    const fixture = await startPaymentFixture(); t.after(() => fixture.close());
    const service = fixture.services.direct_x402;
    const purchase_id = `x402-body-${failure}`;
    const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
    fixture.controls.paid_x402_body = failure;
    await assert.doesNotReject(async () => {
      const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { signature: await fixture.sign(prepared.prepared) } });
      assert.equal(result.fulfillment, 'uncertain');
      assert.equal(result.result, null);
      assert.equal(result.settlement.amount, prepared.quote.amount);
      assert.ok(fixture.receipts.has(result.settlement.reference));
      assert.equal((result.receipt as { transaction: string }).transaction, result.settlement.reference);
    }, 'an unreadable body cannot discard the received settlement hash');
    assert.ok(fixture.counts.rpc >= 2, 'receipt headers alone do not prove payment');
    assert.equal(fixture.counts.direct_x402, 1, 'the paid request must not be retried');
    assert.equal(fixture.receipts.size, 1);
  });
}

for (const invalid of ['missing_receipt', 'corrupt_chain'] as const) {
  test(`x402 unreadable body cannot turn ${invalid} into a verified settlement`, async t => {
    const fixture = await startPaymentFixture(); t.after(() => fixture.close());
    const service = fixture.services.direct_x402;
    const purchase_id = `x402-invalid-body-${invalid}`;
    const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
    fixture.controls.paid_x402_body = invalid === 'missing_receipt' ? 'missing_receipt' : 'oversized';
    fixture.controls.corrupt_settlement = invalid === 'corrupt_chain';
    await assert.rejects(handleCommand({ op: 'execute', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { signature: await fixture.sign(prepared.prepared) } }), invalid === 'missing_receipt' ? /without a verified settlement/ : /chain settlement does not match/);
    assert.equal(fixture.counts.direct_x402, 1);
  });
}

for (const failure of ['http_reset', 'mcp_reset', 'oversized_body'] as const) {
  test(`verified MPP settlement survives ${failure} with uncertain fulfillment and no retry`, async t => {
    const fixture = await startPaymentFixture(); t.after(() => fixture.close());
    const service = failure === 'mcp_reset'
      ? { ...fixture.services.direct_mpp, transport: 'mcp' as const, tool_name: 'data', url: `${fixture.url}/mcp-mpp` }
      : fixture.services.direct_mpp;
    const purchase_id = `mpp-vendor-${failure}`;
    const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
    const transaction_hash = fixture.broadcast(prepared.signing.params[0]);
    fixture.controls.paid_mpp_failure = failure;
    await assert.doesNotReject(async () => {
      const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { transaction_hash } });
      assert.equal(result.fulfillment, 'uncertain', 'a failed paid response does not establish whether the vendor fulfilled');
      assert.equal(result.result, null, 'transport errors must not expose private response or credential material');
      assert.equal(result.settlement.reference, transaction_hash);
      assert.equal(result.settlement.amount, prepared.quote.amount);
      assert.equal((result.receipt as { reference: string }).reference, transaction_hash);
    }, 'a vendor response failure cannot discard an independently verified transfer');
    assert.ok(fixture.counts.rpc >= 2, 'the returned settlement requires independent chain evidence');
    assert.equal(fixture.counts[failure === 'mcp_reset' ? 'mpp_mcp' : 'direct_mpp'], 1, 'neither the payment nor the paid request may be retried');
    assert.equal(fixture.receipts.size, 1, 'the wallet broadcast remains the only payment');
  });
}

test('MPP expiry while MCP connects preserves settlement without an expired paid tool call', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  let clock = Date.now(); t.mock.method(Date, 'now', () => clock);
  const service = { ...fixture.services.direct_mpp, transport: 'mcp' as const, tool_name: 'data', url: `${fixture.url}/mcp-mpp` };
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'mpp-connect-expiry', service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
  const transaction_hash = fixture.broadcast(prepared.signing.params[0]);
  let advanced = false;
  fixture.controls.on_mcp_initialize = () => { clock += 301_000; advanced = true; };
  const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'mpp-connect-expiry', service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { transaction_hash } });
  assert.ok(advanced, 'the clock barrier must run during the connected SDK handshake');
  assert.equal(fixture.counts.mpp_mcp, 0, 'expired MPP credentials must not reach tools/call after connection');
  assert.equal(result.fulfillment, 'failed');
  assert.equal(result.result, null);
  assert.equal(result.settlement.reference, transaction_hash, 'an already verified payment remains accountable');
  assert.equal((result.receipt as { reference: string }).reference, transaction_hash);
});

for (const protocol of ['x402', 'mpp'] as const) {
  test(`direct ${protocol} MCP uses the official connected transport and returns verified data`, async t => {
    const fixture = await startPaymentFixture(); t.after(() => fixture.close());
    const service = { ...fixture.services[protocol === 'x402' ? 'direct_x402' : 'direct_mpp'], transport: 'mcp' as const, tool_name: 'data', url: `${fixture.url}/mcp-${protocol}` };
    const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: `mcp-${protocol}`, service, wallet_address: fixture.address, arguments: { query: 'research' }, resource: 'https://hearth.test/mcp' });
    const proof = protocol === 'x402' ? { signature: await fixture.sign(prepared.prepared) } : { transaction_hash: fixture.broadcast(prepared.signing.params[0]) };
    const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: `mcp-${protocol}`, service, wallet_address: fixture.address, prepared: prepared.prepared, proof });
    assert.equal(result.fulfillment, 'succeeded');
    assert.equal(fixture.counts[protocol === 'x402' ? 'x402_mcp' : 'mpp_mcp'], 1);
  });
}

test('a successful facilitator JSON receipt without the approved chain transfer cannot fulfill retail', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const service = fixture.services.retail_x402;
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'bad-chain', service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
  fixture.controls.corrupt_settlement = true;
  await assert.rejects(handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'bad-chain', service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { signature: await fixture.sign(prepared.prepared) } }), /chain settlement does not match/);
  assert.equal(fixture.counts.settle, 1, 'an uncertain external effect remains visible');
  assert.equal(fixture.counts.upstream, 0);
});

test('a configured MCP resource identifier is distinct from its fetched HTTP endpoint', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  fixture.controls.mcp_resource = 'mcp://tool/custom-research';
  const service = { ...fixture.services.direct_x402, transport: 'mcp' as const, tool_name: 'data', resource_url: fixture.controls.mcp_resource, url: `${fixture.url}/mcp-x402` };
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'custom-resource', service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
  const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'custom-resource', service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { signature: await fixture.sign(prepared.prepared) } });
  assert.equal(result.fulfillment, 'succeeded');
  assert.equal(fixture.counts.x402_mcp, 1);
});

test('a direct MCP challenge for a different configured resource cannot reach wallet signing', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  fixture.controls.mcp_resource = 'mcp://tool/other-resource';
  const service = { ...fixture.services.direct_x402, transport: 'mcp' as const, tool_name: 'data', resource_url: 'mcp://tool/expected-resource', url: `${fixture.url}/mcp-x402` };
  await assert.rejects(handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'wrong-resource', service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' }), /resource differs/);
  assert.equal(fixture.counts.x402_mcp, 0);
  assert.equal(fixture.counts.facilitator_requests, 0);
});

test('expiry during asynchronous facilitator verification prevents a new settlement', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  let clock = Date.now(); t.mock.method(Date, 'now', () => clock);
  const service = fixture.services.retail_x402;
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'slow-verify', service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
  fixture.controls.on_verify = () => { clock += 301_000; };
  await assert.rejects(handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'slow-verify', service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { signature: await fixture.sign(prepared.prepared) } }), /quote expired/);
  assert.equal(fixture.counts.verify, 1);
  assert.equal(fixture.counts.settle, 0, 'a passed non-mutating check does not authorize a later expired charge');
});

test('an expired MPP hash from another challenge is rejected even when wallet and amount match', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const service = fixture.services.direct_mpp;
  const make = (purchase_id: string) => handleCommand({ op: 'prepare', allow_loopback: true, purchase_id, service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
  const first = await make('memo-first'), second = await make('memo-second');
  const transaction_hash = fixture.broadcast(first.signing.params[0]);
  second.prepared.quote.expiresAt = Math.floor(Date.now() / 1000) - 1;
  await assert.rejects(handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'memo-second', service, wallet_address: fixture.address, prepared: second.prepared, proof: { transaction_hash } }), /challenge/);
  assert.equal(fixture.counts.direct_mpp, 0);
});

async function cli(command: unknown) {
  const child = spawn(process.execPath, ['src/helper-cli.ts'], { cwd: new URL('../', import.meta.url), stdio: ['pipe', 'pipe', 'pipe'] });
  const stdout: Buffer[] = [], stderr: Buffer[] = [];
  child.stdout.on('data', value => stdout.push(value)); child.stderr.on('data', value => stderr.push(value));
  child.stdin.on('error', () => undefined);
  child.stdin.end(JSON.stringify(command));
  const [status] = await once(child, 'close');
  assert.equal(status, 0, Buffer.concat(stderr).toString());
  assert.equal(Buffer.concat(stderr).toString(), '', 'the helper never logs submitted material');
  const text = Buffer.concat(stdout).toString();
  assert.equal(text.trim().split('\n').length, 1);
  return JSON.parse(text);
}

test('GET vendor arguments are encoded as query values without replacing fixed operator parameters', async t => {
  const fixture = await startPaymentFixture(); t.after(() => fixture.close());
  const service = { ...fixture.services.retail_x402, method: 'GET', url: `${fixture.url}/upstream?dataset=fixed` };
  const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'get-query', service, wallet_address: fixture.address, arguments: { query: 'at&t = market/US', limit: 2 }, resource: 'https://hearth.test/mcp' });
  await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: 'get-query', service, wallet_address: fixture.address, prepared: prepared.prepared, proof: { signature: await fixture.sign(prepared.prepared) } });
  const result = await handleCommand({ op: 'fulfill', allow_loopback: true, purchase_id: 'get-query', service, prepared: prepared.prepared });
  assert.deepEqual(JSON.parse(String(result.result)).input, { dataset: 'fixed', query: 'at&t = market/US', limit: '2' });
  await assert.rejects(handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: 'replace-query', service, wallet_address: fixture.address, arguments: { dataset: 'changed' }, resource: 'https://hearth.test/mcp' }), /cannot replace/);
});

for (const protocol of ['x402', 'mpp'] as const) {
  test(`pending ${protocol} receipt can confirm without repeating the paid request`, async t => {
    const fixture = await startPaymentFixture(); t.after(() => fixture.close());
    const service = fixture.services[protocol === 'x402' ? 'direct_x402' : 'direct_mpp'];
    const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: `pending-${protocol}`, service, wallet_address: fixture.address, arguments: {}, resource: 'https://hearth.test/mcp' });
    const proof = protocol === 'x402' ? { signature: await fixture.sign(prepared.prepared) } : { transaction_hash: fixture.broadcast(prepared.signing.params[0]) };
    fixture.controls.pending_reads = 1;
    await assert.doesNotReject(async () => {
      const result = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: `pending-${protocol}`, service, wallet_address: fixture.address, prepared: prepared.prepared, proof });
      assert.equal(result.fulfillment, 'succeeded');
    }, 'an ordinary unmined transaction should use bounded read-only confirmation');
    assert.equal(fixture.counts[protocol === 'x402' ? 'direct_x402' : 'direct_mpp'], 1);
  });
}
test('one-command CLI emits one bounded JSON reply and never echoes oversized input', async () => {
  const command = { op: 'prepare', allow_loopback: true, purchase_id: 'cli', service, wallet_address: account.address, arguments: {}, resource: 'https://hearth.test/mcp' };
  const accepted = await cli(command);
  assert.equal(accepted.ok, true);
  assert.equal(accepted.value.quote.amount, '15000');
  const rejected = await cli({ ...command, arguments: { query: 'private-marker-' + 'x'.repeat(1_048_576) } });
  assert.equal(rejected.ok, false);
  assert.match(rejected.error, /input exceeds its limit/);
  assert.ok(!JSON.stringify(rejected).includes('private-marker'));
});
