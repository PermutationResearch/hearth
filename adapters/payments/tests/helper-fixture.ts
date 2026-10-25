import { createServer, type IncomingMessage } from 'node:http';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { generatePrivateKey, privateKeyToAccount } from 'viem/accounts';
import { decodeFunctionData, encodeAbiParameters, encodeEventTopics, parseAbi, verifyTypedData, type Hex } from 'viem';
import { Abis } from 'viem/tempo';
import { Challenge, Credential, Receipt } from 'mppx';
import { Attribution, Proof } from 'mppx/tempo';
import { decodePaymentSignatureHeader, encodePaymentRequiredHeader, encodePaymentResponseHeader } from '@x402/core/http';
import type { PaymentPayload, PaymentRequired } from '@x402/core/types';
import type { Prepared, Service } from '../src/helper-types.ts';
import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StreamableHTTPServerTransport } from '@modelcontextprotocol/sdk/server/streamableHttp.js';
import { CallToolRequestSchema, ListToolsRequestSchema, McpError } from '@modelcontextprotocol/sdk/types.js';
import { attachPaymentResponseToMeta } from '@x402/mcp';

const asset = '0x036CbD53842c5426634e7929541eC2318f3dCF7e';
const tempoAsset = '0x20c0000000000000000000000000000000000001';
const recipient = '0x1111111111111111111111111111111111111111';
const transfer = parseAbi(['event Transfer(address indexed from, address indexed to, uint256 value)', 'event AuthorizationUsed(address indexed authorizer, bytes32 indexed nonce)']);

async function input(request: IncomingMessage): Promise<Record<string, unknown>> {
  let text = ''; for await (const chunk of request) text += chunk.toString();
  return text ? JSON.parse(text) as Record<string, unknown> : {};
}
export async function startPaymentFixture() {
  const account = privateKeyToAccount(generatePrivateKey());
  const receipts = new Map<string, Record<string, unknown>>();
  const counts = { upstream: 0, direct_x402: 0, direct_mpp: 0, x402_mcp: 0, mpp_mcp: 0, verify: 0, settle: 0, facilitator_requests: 0, rpc: 0 };
  const controls = { corrupt_settlement: false, pending_reads: 0, mcp_resource: '', paid_x402_body: '' as '' | 'oversized' | 'reset' | 'missing_receipt', paid_mpp_failure: '' as '' | 'http_reset' | 'mcp_reset' | 'oversized_body', on_verify: (): void => {}, on_mcp_initialize: (): void => {} };
  const tag = randomBytes(8).toString('hex').toUpperCase();
  const environment = { [`HEARTH_FIXTURE_SECRET_${tag}`]: randomBytes(32).toString('hex'), [`HEARTH_FIXTURE_HEADERS_${tag}`]: JSON.stringify({ authorization: 'Bearer hearth-test-upstream' }) };
  for (const [key, value] of Object.entries(environment)) process.env[key] = value;
  let url = '';
  const receipt = (hash: Hex, token: string, logs: Record<string, unknown>[]) => ({ transactionHash: hash, blockHash: `0x${'33'.repeat(32)}`, blockNumber: '0x1', cumulativeGasUsed: '0x5208', effectiveGasPrice: '0x1', from: account.address, gasUsed: '0x5208', logs: logs.map((log, i) => ({ ...log, address: token, blockHash: `0x${'33'.repeat(32)}`, blockNumber: '0x1', transactionHash: hash, transactionIndex: '0x0', logIndex: `0x${i.toString(16)}`, removed: false })), logsBloom: `0x${'00'.repeat(256)}`, status: '0x1', to: token, transactionIndex: '0x0', type: '0x2' });
  function settleX402(payload: PaymentPayload): Hex {
    const a = (payload.payload as { authorization: { nonce: Hex; value: string; from: Hex; to: Hex } }).authorization;
    const hash = `0x${randomBytes(32).toString('hex')}` as Hex;
    receipts.set(hash, receipt(hash, asset, [
      { topics: encodeEventTopics({ abi: transfer, eventName: 'Transfer', args: { from: a.from, to: a.to } }), data: encodeAbiParameters([{ type: 'uint256' }], [BigInt(a.value) + (controls.corrupt_settlement ? 1n : 0n)]) },
      { topics: encodeEventTopics({ abi: transfer, eventName: 'AuthorizationUsed', args: { authorizer: a.from, nonce: a.nonce } }), data: '0x' },
    ]));
    return hash;
  }
  function broadcast(tx: unknown): Hex {
    const transaction = tx as { from: string; to: string; data: Hex; value: string; chainId: string };
    const decoded = decodeFunctionData({ abi: Abis.tip20, data: transaction.data });
    if (decoded.functionName !== 'transferWithMemo' || transaction.from.toLowerCase() !== account.address.toLowerCase() || transaction.to.toLowerCase() !== tempoAsset.toLowerCase() || transaction.value !== '0x0') throw new Error('invalid fixture wallet transaction');
    const [to, amount, memo] = decoded.args;
    const hash = `0x${randomBytes(32).toString('hex')}` as Hex;
    receipts.set(hash, receipt(hash, tempoAsset, [{ topics: encodeEventTopics({ abi: Abis.tip20, eventName: 'TransferWithMemo', args: { from: account.address, to, memo } }), data: encodeAbiParameters([{ type: 'uint256' }], [amount]) }]));
    return hash;
  }
  function payMppChallenge(challenge: Challenge.Challenge): string {
    const memo = Attribution.encode({ challengeId: challenge.id, serverId: challenge.realm });
    const hash = `0x${randomBytes(32).toString('hex')}` as Hex;
    receipts.set(hash, receipt(hash, tempoAsset, [{ topics: encodeEventTopics({ abi: Abis.tip20, eventName: 'TransferWithMemo', args: { from: account.address, to: recipient, memo } }), data: encodeAbiParameters([{ type: 'uint256' }], [BigInt(String(challenge.request.amount))]) }]));
    return Credential.serialize({ challenge, payload: { type: 'hash', hash }, source: Proof.proofSource({ address: account.address, chainId: 42431 }) });
  }
  function required(resource: string): PaymentRequired {
    return { x402Version: 2, resource: { url: resource }, accepts: [{ scheme: 'exact', network: 'eip155:84532', asset, payTo: recipient, amount: '10000', maxTimeoutSeconds: 300, extra: { name: 'USDC', version: '2' } }] };
  }
  const server = createServer(async (request, response) => {
    try {
      const query = new URL(request.url ?? '/', url);
      const path = query.pathname;
      const requestBody = await input(request);
      if (path === '/mcp-x402' || path === '/mcp-mpp') {
        if (requestBody.method === 'initialize') controls.on_mcp_initialize();
        const params = requestBody.params as { _meta?: Record<string, unknown> } | undefined;
        if (path === '/mcp-mpp' && requestBody.method === 'tools/call' && params?._meta?.['org.paymentauth/credential'] && controls.paid_mpp_failure === 'mcp_reset') {
          counts.mpp_mcp++; response.destroy(); return;
        }
        const protocol = new Server({ name: 'hearth-payment-fixture', version: '1.0.0' }, { capabilities: { tools: {} } });
        const transport = new StreamableHTTPServerTransport({ sessionIdGenerator: undefined, enableJsonResponse: true });
        protocol.setRequestHandler(ListToolsRequestSchema, async () => ({ tools: [{ name: 'data', inputSchema: { type: 'object' } }] }));
        protocol.setRequestHandler(CallToolRequestSchema, async message => {
          if (path === '/mcp-x402') {
            const paid = message.params._meta?.['x402/payment'] as PaymentPayload | undefined;
            if (!paid) { const challenge = required(controls.mcp_resource || `${url}/mcp-x402`); return { isError: true, content: [{ type: 'text', text: JSON.stringify(challenge) }], structuredContent: challenge }; }
            counts.x402_mcp++;
            return attachPaymentResponseToMeta({ content: [{ type: 'text', text: 'direct MCP x402 data' }] }, { success: true, network: 'eip155:84532', transaction: settleX402(paid) });
          }
          const serialized = message.params._meta?.['org.paymentauth/credential'];
          if (!serialized) {
            const challenge = Challenge.from({ secretKey: environment[`HEARTH_FIXTURE_SECRET_${tag}`], realm: new URL(url).host, method: 'tempo', intent: 'charge', expires: new Date(Date.now() + 300_000).toISOString(), opaque: randomBytes(8).toString('base64url'), request: { amount: '10000', currency: tempoAsset, recipient, methodDetails: { chainId: 42431, supportedModes: ['push'] } } });
            throw new McpError(-32042, 'Payment required', { httpStatus: 402, challenges: [challenge] });
          }
          const c = typeof serialized === 'string' ? Credential.deserialize<{ hash: string }>(serialized) : serialized as Credential.Credential<{ hash: string }>;
          if (!receipts.has(c.payload.hash)) throw new Error('unknown MCP payment');
          counts.mpp_mcp++;
          return { content: [{ type: 'text', text: 'direct MCP MPP data' }], _meta: { 'org.paymentauth/receipt': { method: 'tempo', status: 'success', reference: c.payload.hash, timestamp: new Date().toISOString() } } };
        });
        try { await protocol.connect(transport); await transport.handleRequest(request, response, requestBody); }
        finally { await protocol.close(); await transport.close(); }
        return;
      }
      response.setHeader('content-type', 'application/json');
      if (path === '/rpc' || path === '/mpp-rpc') {
        counts.rpc++;
        const method = requestBody.method;
        const params = requestBody.params as unknown[];
        const result = method === 'eth_chainId' ? (path === '/mpp-rpc' ? '0xa5bf' : '0x14a34') : method === 'eth_getTransactionReceipt' ? (controls.pending_reads-- > 0 ? null : receipts.get(String(params[0])) ?? null) : method === 'eth_blockNumber' ? '0x1' : undefined;
        response.end(JSON.stringify(result === undefined ? { jsonrpc: '2.0', id: requestBody.id, error: { code: -32601, message: 'unsupported fixture RPC' } } : { jsonrpc: '2.0', id: requestBody.id, result })); return;
      }
      if (path === '/facilitator/supported') { response.end(JSON.stringify({ kinds: [{ x402Version: 2, scheme: 'exact', network: 'eip155:84532' }], extensions: [], signers: {} })); return; }
      if (path === '/facilitator/verify' || path === '/facilitator/settle') {
        counts.facilitator_requests++;
        const payload = requestBody.paymentPayload as PaymentPayload;
        const accepted = requestBody.paymentRequirements as Record<string, unknown>;
        const auth = (payload.payload as { authorization: Record<string, unknown>; signature: Hex });
        const valid = await verifyTypedData({ domain: { name: 'USDC', version: '2', chainId: 84532, verifyingContract: asset }, primaryType: 'TransferWithAuthorization', types: { TransferWithAuthorization: [{ name: 'from', type: 'address' }, { name: 'to', type: 'address' }, { name: 'value', type: 'uint256' }, { name: 'validAfter', type: 'uint256' }, { name: 'validBefore', type: 'uint256' }, { name: 'nonce', type: 'bytes32' }] }, message: { from: String(auth.authorization.from) as Hex, to: String(auth.authorization.to) as Hex, value: BigInt(String(auth.authorization.value)), validAfter: BigInt(String(auth.authorization.validAfter)), validBefore: BigInt(String(auth.authorization.validBefore)), nonce: String(auth.authorization.nonce) as Hex }, signature: auth.signature, address: account.address });
        if (!valid || auth.authorization.value !== accepted.amount || String(auth.authorization.to).toLowerCase() !== recipient.toLowerCase()) throw new Error('fixture facilitator rejected invalid authorization');
        if (path.endsWith('/verify')) { counts.verify++; controls.on_verify(); response.end(JSON.stringify({ isValid: true, payer: account.address })); }
        else { counts.settle++; response.end(JSON.stringify({ success: true, network: 'eip155:84532', payer: account.address, transaction: settleX402(payload) })); }
        return;
      }
      if (path === '/direct-x402') {
        if (!request.headers['payment-signature']) { response.statusCode = 402; response.setHeader('payment-required', encodePaymentRequiredHeader(required(`${url}${request.url}`))); response.end('{}'); return; }
        const payload = decodePaymentSignatureHeader(String(request.headers['payment-signature']));
        counts.direct_x402++;
        const transaction = settleX402(payload);
        if (controls.paid_x402_body !== 'missing_receipt') response.setHeader('payment-response', encodePaymentResponseHeader({ success: true, network: 'eip155:84532', transaction }));
        if (controls.paid_x402_body === 'reset') {
          response.flushHeaders(); response.write('partial');
          await new Promise<void>(resolve => setTimeout(resolve, 20));
          response.destroy(); return;
        }
        if (controls.paid_x402_body) { response.end('x'.repeat(1_048_577)); return; }
        response.end(JSON.stringify({ data: 'direct x402 result' })); return;
      }
      if (path === '/direct-mpp') {
        if (!request.headers.authorization) {
          const challenge = Challenge.from({ secretKey: environment[`HEARTH_FIXTURE_SECRET_${tag}`], realm: new URL(url).host, method: 'tempo', intent: 'charge', expires: new Date(Date.now() + 300_000).toISOString(), opaque: randomBytes(8).toString('base64url'), request: { amount: '10000', currency: tempoAsset, recipient, methodDetails: { chainId: 42431, supportedModes: ['push'] } } });
          response.statusCode = 402; response.setHeader('www-authenticate', Challenge.serialize(challenge)); response.end('{}'); return;
        }
        const c = Credential.deserialize<{ type: 'hash'; hash: string }>(String(request.headers.authorization));
        if (!receipts.has(c.payload.hash)) throw new Error('fixture vendor rejected unknown transfer');
        counts.direct_mpp++;
        if (controls.paid_mpp_failure === 'http_reset') { response.destroy(); return; }
        if (controls.paid_mpp_failure === 'oversized_body') { response.end('x'.repeat(1_048_577)); return; }
        response.setHeader('payment-receipt', Receipt.serialize({ method: 'tempo', reference: c.payload.hash, status: 'success', timestamp: new Date().toISOString() })); response.end(JSON.stringify({ data: 'direct MPP result' })); return;
      }
      if (path === '/upstream') {
        if (request.headers.authorization !== 'Bearer hearth-test-upstream') { response.statusCode = 403; response.end('{}'); return; }
        counts.upstream++; response.end(JSON.stringify({ data: 'retail result', input: request.method === 'GET' ? Object.fromEntries(query.searchParams) : requestBody })); return;
      }
      response.statusCode = 404; response.end('{}');
    } catch { response.statusCode = 500; response.end(JSON.stringify({ error: 'fixture request failed' })); }
  });
  server.listen(0, '127.0.0.1'); await once(server, 'listening');
  const listening = server.address(); if (!listening || typeof listening === 'string') throw new Error('fixture did not listen');
  url = `http://127.0.0.1:${listening.port}`;
  const base: Service = { id: 'direct-x402', name: 'Direct x402', mode: 'direct', protocol: 'x402', network: 'eip155:84532', asset, recipient, max_amount: '15000', url: `${url}/direct-x402`, transport: 'http', rpc_url: `${url}/rpc` };
  const services = {
    direct_x402: base,
    retail_x402: { ...base, id: 'retail-x402', name: 'Retail x402', mode: 'retail', url: `${url}/upstream`, wholesale_amount: '10000', markup_basis_points: 5000, facilitator_url: `${url}/facilitator`, headers_env: `HEARTH_FIXTURE_HEADERS_${tag}` } as Service,
    direct_mpp: { ...base, id: 'direct-mpp', name: 'Direct MPP', protocol: 'mpp', network: 'eip155:42431', asset: tempoAsset, url: `${url}/direct-mpp`, rpc_url: `${url}/mpp-rpc` } as Service,
    retail_mpp: { ...base, id: 'retail-mpp', name: 'Retail MPP', mode: 'retail', protocol: 'mpp', network: 'eip155:42431', asset: tempoAsset, url: `${url}/upstream`, rpc_url: `${url}/mpp-rpc`, wholesale_amount: '10000', markup_basis_points: 5000, challenge_secret_env: `HEARTH_FIXTURE_SECRET_${tag}`, headers_env: `HEARTH_FIXTURE_HEADERS_${tag}` } as Service,
  };
  return { url, services, account, address: account.address, environment, counts, controls, receipts, broadcast, payMppChallenge,
    sign: (prepared: Prepared) => account.signTypedData(JSON.parse(String(prepared.signing.params[1]))),
    async close() { for (const key of Object.keys(environment)) delete process.env[key]; server.closeAllConnections(); await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve())); },
  };
}
