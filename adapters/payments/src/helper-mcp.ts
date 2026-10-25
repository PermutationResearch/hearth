import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';
import { credentials } from './helper-io.ts';
import { endpoint, type Service } from './helper-types.ts';

/** Own and join the SDK connection for one stateless tool exchange. */
export async function callMcp(service: Service, args: Record<string, unknown>, meta?: Record<string, unknown>, beforeCall?: () => void): Promise<Record<string, unknown>> {
  const client = new Client({ name: 'hearth-paid-tools', version: '1.0.0' });
  const transport = new StreamableHTTPClientTransport(new URL(endpoint(service.url)), { requestInit: { headers: credentials(service), redirect: 'manual' } });
  try {
    await client.connect(transport, { timeout: 15_000 });
    beforeCall?.();
    return await client.callTool({ name: service.tool_name ?? service.id, arguments: args, ...(meta ? { _meta: meta } : {}) }, undefined, { timeout: 15_000 });
  } finally {
    await client.close();
    await transport.close();
  }
}
