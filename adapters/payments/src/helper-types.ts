import { createHash } from 'node:crypto';
import { AsyncLocalStorage } from 'node:async_hooks';
import { isAddress, type Address } from 'viem';
import type { Quote, VendorRequest } from './purchase.ts';

export interface Service {
  id: string; name: string; mode: 'direct' | 'retail'; protocol: 'x402' | 'mpp';
  network: `eip155:${string}`; asset: Address; recipient: Address; max_amount: string;
  url: string; transport: 'http' | 'mcp'; method?: string; tool_name?: string; headers_env?: string;
  rpc_url: string; wholesale_amount?: string; markup_basis_points?: number;
  facilitator_url?: string; challenge_secret_env?: string;
  /** MCP payment identity, separate from the fetched transport endpoint. */
  resource_url?: string;
  /** HTTP vendors that bind their challenge and retry to the broker purchase UUID. */
  request_id_header?: string;
}
export interface Signing { method: 'eth_signTypedData_v4' | 'eth_sendTransaction'; params: unknown[]; broadcasts: boolean }
export interface Retail { wholesale_amount: string; retail_amount: string; margin_amount: string }
export interface Prepared {
  schema_version: 1; purchase_id: string; service_digest: string; wallet_address: Address;
  request: VendorRequest; arguments: Record<string, unknown>; resource: string;
  quote: Quote; signing: Signing; payment_required: unknown; protocol_data: Record<string, unknown>;
}
export interface PrepareCommand { op: 'prepare'; purchase_id: string; service: Service; wallet_address: string; arguments: Record<string, unknown>; resource: string }
export interface ExecuteCommand { op: 'execute'; purchase_id: string; service: Service; wallet_address: string; prepared: Prepared; proof: unknown }
export interface FulfillCommand { op: 'fulfill'; purchase_id: string; service: Service; prepared: Prepared }
export type Command = PrepareCommand | ExecuteCommand | FulfillCommand;
export interface Execution {
  receipt: unknown; settlement: { reference: string; amount: string };
  result: unknown; fulfillment: 'succeeded' | 'failed' | 'not_started' | 'uncertain';
}
export class HelperError extends Error {}
export const helperContext = new AsyncLocalStorage<{ allow_loopback: boolean }>();
export function requireThat(condition: unknown, message: string): asserts condition { if (!condition) throw new HelperError(message); }
export function object(value: unknown): Record<string, unknown> {
  requireThat(typeof value === 'object' && value !== null && !Array.isArray(value), 'expected a JSON object');
  return value as Record<string, unknown>;
}
export function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, item) => {
    if (typeof item === 'bigint') return item.toString();
    if (item && typeof item === 'object' && !Array.isArray(item)) return Object.fromEntries(Object.entries(item).sort(([a], [b]) => a.localeCompare(b)));
    return item;
  });
}
export function hash(value: unknown): string { return createHash('sha256').update(canonical(value)).digest('hex'); }
export function same(a: unknown, b: unknown): boolean { return canonical(a) === canonical(b); }
export function address(value: string): Address { requireThat(isAddress(value), 'invalid wallet or token address'); return value as Address; }
export function chain(service: Service): number {
  requireThat(/^eip155:[1-9][0-9]*$/.test(service.network), 'unsupported payment network');
  const id = Number(service.network.slice(7));
  requireThat(Number.isSafeInteger(id), 'unsupported payment network'); return id;
}
export function endpoint(value: string): string {
  const url = new URL(value);
  requireThat(!url.username && !url.password && (url.protocol === 'https:' || (helperContext.getStore()?.allow_loopback && url.protocol === 'http:' && ['127.0.0.1', '[::1]', 'localhost'].includes(url.hostname))), 'payment endpoint requires HTTPS or configured loopback');
  return url.href;
}
export function validateService(service: Service): void {
  requireThat(service && typeof service.id === 'string' && ['direct', 'retail'].includes(service.mode) && ['x402', 'mpp'].includes(service.protocol) && ['http', 'mcp'].includes(service.transport), 'invalid payment service');
  chain(service); address(service.asset); address(service.recipient); endpoint(service.url); endpoint(service.rpc_url);
  requireThat(/^[1-9][0-9]*$/.test(service.max_amount) && BigInt(service.max_amount) <= 9223372036854775807n, 'invalid atomic payment cap');
  requireThat(['GET', 'POST'].includes(service.method ?? 'POST'), 'unsupported vendor method');
  if (service.request_id_header != null) requireThat(typeof service.request_id_header === 'string' && service.request_id_header.toLowerCase() === 'x-request-id' && service.transport === 'http', 'unsupported vendor request ID header');
  if (service.facilitator_url) endpoint(service.facilitator_url);
  if (service.resource_url != null) {
    requireThat(typeof service.resource_url === 'string' && service.resource_url.length > 0 && Buffer.byteLength(service.resource_url) <= 2048 && !/[\s\u0000-\u001f\u007f]/.test(service.resource_url), 'invalid MCP resource identifier');
    new URL(service.resource_url);
  }
}
export function bind(command: ExecuteCommand | FulfillCommand): Prepared {
  validateService(command.service);
  const p = command.prepared;
  requireThat(p?.schema_version === 1 && p.purchase_id === command.purchase_id && p.service_digest === hash(command.service), 'prepared purchase identity or configuration changed');
  if (command.op === 'execute') requireThat(p.wallet_address.toLowerCase() === address(command.wallet_address).toLowerCase(), 'wallet payment proof does not match this purchase');
  requireThat(p.quote.protocol === command.service.protocol && p.quote.network === command.service.network && p.quote.asset.toLowerCase() === command.service.asset.toLowerCase() && p.quote.recipient.toLowerCase() === command.service.recipient.toLowerCase() && BigInt(p.quote.amount) <= BigInt(command.service.max_amount), 'prepared payment terms changed');
  return p;
}
