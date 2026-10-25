import assert from 'node:assert/strict';
import { test } from 'node:test';
import { x402ResourceServer } from '@x402/core/server';
import { x402Client } from '@x402/core/client';
import { ExactEvmScheme as ServerScheme } from '@x402/evm/exact/server';
import { ExactEvmScheme as ClientScheme } from '@x402/evm/exact/client';
import { attachPaymentToMeta, extractPaymentResponseFromMeta } from '@x402/mcp';
import { decodePaymentRequiredHeader } from '@x402/core/http';
import { generatePrivateKey, privateKeyToAccount } from 'viem/accounts';
import { createRetailMcpTool } from '../src/merchant.ts';

test('marked-up MCP tool requires payment, records retail amount, and invokes upstream once', async () => {
  const network = 'eip155:84532' as const;
  const account = privateKeyToAccount(generatePrivateKey());
  let verified = 0;
  let settled = 0;
  const server = new x402ResourceServer({
    async getSupported() { return { kinds: [{ x402Version: 2, scheme: 'exact', network }], extensions: [], signers: {} }; },
    async verify(_payload, requirements) { verified++; assert.equal(requirements.amount, '15000'); return { isValid: true, payer: account.address }; },
    async settle(_payload, requirements) { settled++; assert.equal(requirements.amount, '15000'); return { success: true, network, transaction: 'local-facilitator-fixture' }; },
  }).register(network, new ServerScheme());
  await server.initialize();
  let executed = 0;
  let admitted = 0;
  const tool = createRetailMcpTool(server, {
    offer: { network, scheme: 'exact', asset: '0x036CbD53842c5426634e7929541eC2318f3dCF7e', payTo: '0x1111111111111111111111111111111111111111', amount: '0', maxTimeoutSeconds: 60, extra: { name: 'USDC', version: '2' } },
    wholesale: '10000', markupBasisPoints: 5000, resource: { url: 'mcp://tool/research' },
    authorize: async () => { admitted++; }, hooks: {},
  }, async () => { executed++; return { content: [{ type: 'text', text: 'upstream data' }] }; });
  const challenge = await tool({ query: 'hello' }, {});
  assert.equal(challenge.isError, true);
  assert.equal(executed, 0);
  const required = decodePaymentRequiredHeader(Buffer.from(JSON.stringify(challenge.structuredContent)).toString('base64'));
  assert.equal(required.accepts[0].amount, '15000');
  const client = new x402Client().register(network, new ClientScheme(account));
  const payload = await client.createPaymentPayload(required);
  const paid = await tool({ query: 'hello' }, { _meta: attachPaymentToMeta({ name: 'research' }, payload)._meta });
  assert.equal(paid.isError, undefined);
  assert.equal(executed, 1);
  assert.equal(admitted, 2);
  assert.equal(verified, 1);
  assert.equal(settled, 1);
  assert.equal(extractPaymentResponseFromMeta(paid)?.transaction, 'local-facilitator-fixture');
});
