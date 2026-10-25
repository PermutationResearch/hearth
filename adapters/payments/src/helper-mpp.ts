import { Challenge, Credential, Receipt, Store } from 'mppx';
import { Attribution, Proof } from 'mppx/tempo';
import { tempo } from 'mppx/server';
import { encodeFunctionData, parseEventLogs, type Hex } from 'viem';
import { Abis } from 'viem/tempo';
import { assertChain, assertRequest, body, resolved, rpc, send, settledReceipt } from './helper-io.ts';
import { callMcp } from './helper-mcp.ts';
import { chain, hash, object, requireThat, same, HelperError, type Execution, type Prepared, type Service } from './helper-types.ts';

function secret(service: Service): string {
  const key = service.challenge_secret_env && process.env[service.challenge_secret_env];
  requireThat(key && key.length >= 32, 'retail MPP challenge secret unavailable'); return key;
}
function matching(service: Service, challenge: Challenge.Challenge): void {
  const r = challenge.request;
  const details = object(r.methodDetails);
  requireThat(challenge.method === 'tempo' && challenge.intent === 'charge' && typeof r.amount === 'string' && /^[1-9][0-9]*$/.test(r.amount) && BigInt(r.amount) <= BigInt(service.max_amount)
    && String(r.currency).toLowerCase() === service.asset.toLowerCase() && String(r.recipient).toLowerCase() === service.recipient.toLowerCase()
    && details.chainId === chain(service) && (!details.supportedModes || (Array.isArray(details.supportedModes) && details.supportedModes.includes('push')))
    && (!details.splits || (Array.isArray(details.splits) && details.splits.length === 0)) && !details.feePayer && !details.machineTokenEnabled
    && challenge.expires && Number.isFinite(Date.parse(challenge.expires)), 'MPP challenge does not match the configured charge/push policy');
}
export async function prepareMpp(service: Service, p: Prepared, amount: string | undefined): Promise<void> {
  let challenge: Challenge.Challenge;
  if (service.mode === 'retail') {
    requireThat(amount, 'retail amount unavailable');
    challenge = Challenge.from({ secretKey: secret(service), realm: new URL(p.resource).host, method: 'tempo', intent: 'charge', expires: new Date(Date.now() + 300_000).toISOString(), opaque: Buffer.from(JSON.stringify({ purchase_id: p.purchase_id, resource: p.resource })).toString('base64url'), request: { amount, currency: service.asset, recipient: service.recipient, methodDetails: { chainId: chain(service), supportedModes: ['push'] } } });
  } else if (service.transport === 'mcp') {
    let response: unknown;
    try { response = await callMcp(service, p.arguments); } catch (error) { response = error; }
    const result = object(response);
    const data = object(result.data ?? object(result.error ?? {}).data ?? {});
    requireThat(Array.isArray(data.challenges) && data.challenges.length > 0, 'vendor did not return an MPP MCP challenge');
    challenge = Challenge.Schema.parse(data.challenges[0]);
  } else {
    const request = resolved(service, p.request);
    const response = await send(request.url, { method: request.method, body: request.body, headers: request.headers });
    try {
      requireThat(response.status === 402 && response.headers.has('www-authenticate'), 'vendor did not return an MPP challenge');
      challenge = Challenge.deserialize(response.headers.get('www-authenticate')!);
    } finally { await response.body?.cancel(); }
  }
  matching(service, challenge);
  await assertChain(service);
  const memo = Attribution.encode({ challengeId: challenge.id, serverId: challenge.realm });
  const data = encodeFunctionData({ abi: Abis.tip20, functionName: 'transferWithMemo', args: [service.recipient, BigInt(String(challenge.request.amount)), memo] });
  p.quote = { ...p.quote, offerDigest: hash(challenge), amount: String(challenge.request.amount), expiresAt: Math.floor(Date.parse(challenge.expires!) / 1000) };
  requireThat(p.quote.expiresAt > Math.floor(Date.now() / 1000), 'payment quote expired');
  p.signing = { method: 'eth_sendTransaction', params: [{ from: p.wallet_address, to: service.asset, data, value: '0x0', chainId: `0x${chain(service).toString(16)}` }], broadcasts: true };
  p.payment_required = { httpStatus: 402, challenges: [challenge] };
  p.protocol_data = { challenge, memo };
}

async function credential(service: Service, p: Prepared, proof: unknown): Promise<Credential.Credential<{ type: 'hash'; hash: Hex }>> {
  const input = object(proof);
  const challenge = p.protocol_data.challenge as Challenge.Challenge;
  let c: Credential.Credential;
  if (typeof input.credential === 'string') c = Credential.deserialize(input.credential);
  else if (input.credential) {
    const value = object(input.credential);
    c = { challenge: Challenge.Schema.parse(value.challenge), payload: object(value.payload), ...(typeof value.source === 'string' ? { source: value.source } : {}) };
  }
  else {
    requireThat(typeof input.transaction_hash === 'string' && /^0x[0-9a-f]{64}$/i.test(input.transaction_hash), 'wallet transaction hash is invalid');
    c = Credential.from({ challenge, source: Proof.proofSource({ address: p.wallet_address, chainId: chain(service) }), payload: { type: 'hash', hash: input.transaction_hash } });
  }
  const payload = object(c.payload);
  const source = c.source ? Proof.parsePkhSource(c.source) : undefined;
  requireThat(same(c.challenge, challenge) && payload.type === 'hash' && typeof payload.hash === 'string' && /^0x[0-9a-f]{64}$/i.test(payload.hash)
    && source?.chainId === chain(service) && source.address.toLowerCase() === p.wallet_address.toLowerCase(), 'MPP credential differs from its approved purchase');
  if (service.mode === 'retail') requireThat(Challenge.verify(challenge, { secretKey: secret(service) }), 'retail MPP challenge verification failed');
  return c as Credential.Credential<{ type: 'hash'; hash: Hex }>;
}

/** Independently read the exact chain transfer, including challenge-bound memo. Works after expiry. */
async function verifiedTransfer(service: Service, p: Prepared, c: Credential.Credential<{ type: 'hash'; hash: Hex }>): Promise<Receipt.Receipt & { challengeId: string }> {
  await assertChain(service);
  const client = rpc(service);
  const receipt = await settledReceipt(service, c.payload.hash);
  requireThat(receipt.status === 'success' && receipt.from.toLowerCase() === p.wallet_address.toLowerCase(), 'MPP transaction did not settle from the linked wallet');
  const logs = parseEventLogs({ abi: Abis.tip20, eventName: 'TransferWithMemo', logs: receipt.logs.filter(log => log.address.toLowerCase() === service.asset.toLowerCase()) });
  requireThat(logs.some(log => log.args.from.toLowerCase() === p.wallet_address.toLowerCase() && log.args.to.toLowerCase() === service.recipient.toLowerCase() && log.args.amount === BigInt(p.quote.amount)
    && Attribution.verifyServer(log.args.memo, c.challenge.realm) && Attribution.verifyChallengeBinding(log.args.memo, c.challenge.id)), 'MPP transfer does not match the recipient, amount and challenge');
  if (Math.floor(Date.now() / 1000) < p.quote.expiresAt) {
    // This SDK operation is validation-only. Rust commits durable replay and
    // settlement identity before fulfillment; no helper memory grants authority.
    const [method] = tempo.charge({ recipient: service.recipient, currency: service.asset, store: Store.memory(), getClient: () => client, validateSender: ({ sender }) => sender.toLowerCase() === p.wallet_address.toLowerCase() });
    await method.validate!({ credential: c as Parameters<NonNullable<typeof method.validate>>[0]['credential'], request: c.challenge.request as Parameters<NonNullable<typeof method.validate>>[0]['request'] });
  }
  return { method: 'tempo', status: 'success', reference: c.payload.hash, timestamp: new Date().toISOString(), challengeId: c.challenge.id };
}

export async function executeMpp(service: Service, p: Prepared, proof: unknown): Promise<Execution> {
  const c = await credential(service, p, proof);
  const receipt = await verifiedTransfer(service, p, c);
  if (service.mode === 'retail') return { receipt, settlement: { reference: receipt.reference, amount: p.quote.amount }, result: null, fulfillment: 'not_started' };
  // A popup can outlive its offer. Account for the already-settled transfer,
  // but never resend an expired challenge or create another payment.
  if (Math.floor(Date.now() / 1000) >= p.quote.expiresAt) return { receipt, settlement: { reference: receipt.reference, amount: p.quote.amount }, result: null, fulfillment: 'failed' };
  // Credentials may rotate after the wallet broadcast; no vendor call starts
  // when request resolution fails, but the verified transfer remains accountable.
  let request: ReturnType<typeof assertRequest>;
  try { request = assertRequest(service, p); }
  catch { return { receipt, settlement: { reference: receipt.reference, amount: p.quote.amount }, result: null, fulfillment: 'failed' }; }
  let result: unknown;
  let fulfillment: Execution['fulfillment'];
  const expiredDuringConnect = new HelperError('MPP quote expired before the paid MCP call');
  try {
    if (service.transport === 'mcp') {
      const response = await callMcp(service, p.arguments, { 'org.paymentauth/credential': c }, () => {
        if (Math.floor(Date.now() / 1000) >= p.quote.expiresAt) throw expiredDuringConnect;
      });
      result = response; fulfillment = response.isError ? 'failed' : 'succeeded';
    } else {
      const headers = new Headers(request.headers); headers.set(c.challenge.header ?? 'authorization', Credential.serialize(c));
      const response = await send(request.url, { method: request.method, body: request.body, headers });
      result = await body(response); fulfillment = response.ok ? 'succeeded' : 'failed';
    }
  } catch (error) {
    // Payment was independently verified before vendor access. A lost response
    // cannot erase it or authorize a retry; only pre-call expiry is known failed.
    result = null; fulfillment = error === expiredDuringConnect ? 'failed' : 'uncertain';
  }
  return { receipt, settlement: { reference: receipt.reference, amount: p.quote.amount }, result, fulfillment };
}
