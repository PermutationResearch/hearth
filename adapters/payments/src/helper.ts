import { requestDigest } from './purchase.ts';
import { retailPrice } from './pricing.ts';
import { executeX402, prepareX402 } from './helper-x402.ts';
import { executeMpp, prepareMpp } from './helper-mpp.ts';
import { fulfill, resolved, vendorRequest } from './helper-io.ts';
import { address, bind, hash, helperContext, object, requireThat, validateService, type Command, type Execution, type Prepared, type PrepareCommand, type Retail } from './helper-types.ts';

export interface PreparedResult { quote: Prepared['quote']; prepared: Prepared; signing: Prepared['signing']; payment_required: unknown; retail: Retail | null }

async function prepare(command: PrepareCommand): Promise<PreparedResult> {
  const service = command.service;
  validateService(service);
  requireThat(typeof command.purchase_id === 'string' && command.purchase_id.length > 0 && command.purchase_id.length <= 100 && typeof command.resource === 'string' && command.resource.length <= 2048, 'invalid purchase identity or resource');
  const args = object(command.arguments);
  const request = vendorRequest(service, args, command.purchase_id);
  let retail: Retail | null = null;
  if (service.mode === 'retail') {
    requireThat(typeof service.wholesale_amount === 'string' && Number.isInteger(service.markup_basis_points), 'retail pricing configuration incomplete');
    const amount = retailPrice(service.wholesale_amount, service.markup_basis_points!);
    requireThat(BigInt(amount) > 0n && BigInt(amount) <= BigInt(service.max_amount), 'retail price exceeds its configured cap');
    retail = { wholesale_amount: service.wholesale_amount, retail_amount: amount, margin_amount: (BigInt(amount) - BigInt(service.wholesale_amount)).toString() };
  }
  const prepared: Prepared = {
    schema_version: 1, purchase_id: command.purchase_id, service_digest: hash(service), wallet_address: address(command.wallet_address),
    request, arguments: structuredClone(args), resource: command.resource,
    quote: { protocol: service.protocol, network: service.network, asset: service.asset, recipient: service.recipient, requestDigest: requestDigest(resolved(service, request)), offerDigest: '', amount: '', expiresAt: 0 },
    signing: { method: 'eth_signTypedData_v4', params: [], broadcasts: false }, payment_required: null, protocol_data: {},
  };
  if (service.protocol === 'x402') await prepareX402(service, prepared, retail?.retail_amount);
  else await prepareMpp(service, prepared, retail?.retail_amount);
  return { quote: prepared.quote, prepared, signing: prepared.signing, payment_required: prepared.payment_required, retail };
}

export function handleCommand(input: PrepareCommand & { allow_loopback?: boolean }): Promise<PreparedResult>;
export function handleCommand(input: { op: 'execute' } & Record<string, unknown>): Promise<Execution>;
export function handleCommand(input: { op: 'fulfill' } & Record<string, unknown>): Promise<{ result: unknown; fulfillment: 'succeeded' | 'failed' }>;
export function handleCommand(input: unknown): Promise<unknown>;
export async function handleCommand(input: unknown): Promise<unknown> {
  const raw = object(input);
  return helperContext.run({ allow_loopback: raw.allow_loopback === true }, async () => {
    const command = raw as unknown as Command;
    requireThat(['prepare', 'execute', 'fulfill'].includes(command.op), 'unknown payment helper operation');
    if (command.op === 'prepare') return prepare(command);
    const prepared = bind(command);
    if (command.op === 'execute') return command.service.protocol === 'x402' ? executeX402(command.service, prepared, command.proof) : executeMpp(command.service, prepared, command.proof);
    requireThat(command.service.mode === 'retail', 'only retail purchases have separate upstream fulfillment');
    return fulfill(command.service, prepared);
  });
}
