import { createPublicClient, http, type PublicClient, type Hex } from 'viem';
import { canonical, endpoint, HelperError, requireThat, type Prepared, type Service } from './helper-types.ts';
import { requestDigest, type VendorRequest } from './purchase.ts';

export const MAX_INPUT = 1_048_576;
export const MAX_OUTPUT = 2_097_152;
const MAX_BODY = 1_048_576;
export function credentials(service: Service): Record<string, string> {
  if (!service.headers_env) return {};
  const raw = process.env[service.headers_env];
  requireThat(raw, 'configured vendor credentials unavailable');
  const headers = JSON.parse(raw) as Record<string, unknown>;
  requireThat(headers && typeof headers === 'object' && !Array.isArray(headers) && Object.values(headers).every(value => typeof value === 'string'), 'configured vendor credentials invalid');
  requireThat(Object.keys(headers).every(name => !['host', 'content-length', 'payment-signature', 'payment-required', 'payment-response', 'payment-receipt'].includes(name.toLowerCase())), 'configured vendor credential header is reserved');
  requireThat(!service.request_id_header || Object.keys(headers).every(name => name.toLowerCase() !== 'x-request-id'), 'configured vendor request ID header is reserved');
  return headers as Record<string, string>;
}
export function vendorRequest(service: Service, args: Record<string, unknown>, purchaseId: string): VendorRequest {
  const method = service.transport === 'mcp' ? 'POST' : service.method ?? 'POST';
  const url = new URL(endpoint(service.url));
  if (method === 'GET') for (const [key, value] of Object.entries(args)) {
    requireThat(['string', 'number', 'boolean'].includes(typeof value) && !url.searchParams.has(key), 'GET arguments must be scalar and cannot replace configured query parameters');
    url.searchParams.set(key, String(value));
  }
  if (service.request_id_header) requireThat(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(purchaseId), 'vendor request ID requires a purchase UUID');
  return { url: url.href, method, ...(method === 'POST' ? { body: canonical(args) } : {}), ...(service.request_id_header ? { headers: { 'X-Request-ID': purchaseId } } : {}) };
}
export function resolved(service: Service, request: VendorRequest): VendorRequest {
  return { ...request, headers: { 'content-type': 'application/json', ...request.headers, ...credentials(service) } };
}
export function assertRequest(service: Service, prepared: Prepared): VendorRequest {
  const request = resolved(service, prepared.request);
  requireThat(requestDigest(request) === prepared.quote.requestDigest, 'configured vendor request changed');
  return request;
}
export async function send(url: string, init: RequestInit): Promise<Response> {
  return fetch(endpoint(url), { ...init, redirect: 'manual', signal: AbortSignal.timeout(15_000) });
}
export async function body(response: Response): Promise<string> {
  const reader = response.body?.getReader();
  if (!reader) return '';
  const chunks: Uint8Array[] = [];
  let length = 0;
  try {
    while (true) {
      const { value, done } = await reader.read(); if (done) break;
      length += value.length;
      if (length > MAX_BODY) throw new HelperError('vendor response exceeds its limit');
      chunks.push(value);
    }
    return Buffer.concat(chunks).toString('utf8');
  } finally { await reader.cancel().catch(() => undefined); reader.releaseLock(); }
}
export function rpc(service: Service): PublicClient {
  return createPublicClient({ transport: http(endpoint(service.rpc_url), { timeout: 15_000, retryCount: 0 }) });
}
export async function assertChain(service: Service): Promise<void> {
  const chainId = await rpc(service).getChainId();
  requireThat(`eip155:${chainId}` === service.network, 'configured RPC returned a different network');
}
/** Wait only for the already-submitted hash; never replace or rebroadcast it. */
export async function settledReceipt(service: Service, hash: Hex) {
  return rpc(service).waitForTransactionReceipt({ hash, timeout: 15_000, pollingInterval: 250, checkReplacement: false, retryCount: 0 });
}
/** Upstream fulfillment is separate from payment verification and called only after Rust's claim. */
export async function fulfill(service: Service, prepared: Prepared): Promise<{ result: unknown; fulfillment: 'succeeded' | 'failed' }> {
  const request = assertRequest(service, prepared);
  if (service.transport === 'mcp') {
    const { callMcp } = await import('./helper-mcp.ts');
    const result = await callMcp(service, prepared.arguments);
    return { result, fulfillment: result.isError ? 'failed' : 'succeeded' };
  }
  const response = await send(request.url, { method: request.method, body: request.body, headers: request.headers });
  const result = await body(response);
  return { result, fulfillment: response.ok ? 'succeeded' : 'failed' };
}
