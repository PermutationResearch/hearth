import { spawn, execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
export const cli = fileURLToPath(new URL('../bin/hearth-integrations.mjs', import.meta.url));
export const exec = promisify(execFile);
export function planFor(origin, pathname = '/search') {
  return {
    format: 'hearth.integration.v1', id: 'fixture_search', description: 'Search the public local fixture', origins: [origin],
    inputSchema: { type: 'object', properties: { query: { type: 'string', minLength: 1, maxLength: 100 } }, required: ['query'], additionalProperties: false },
    outputSchema: { type: 'object', properties: { rows: { type: 'array', items: { type: 'string', maxLength: 200 }, maxItems: 5 } }, required: ['rows'], additionalProperties: false },
    actions: [{ kind: 'navigate', url: { origin, path: pathname, query: { q: { input: 'query' } } } }, { kind: 'extract', field: 'rows', selector: { testId: 'result' }, maxChars: 200, maxItems: 5 }],
  };
}
export const provenance = origin => ({ minter: 'fixture coding agent', createdAt: '2026-10-25T12:00:00.000Z', sourceUrls: [origin] });
// onRequest answers server-to-client requests (elicitation); notifications collects the rest.
export function mcpClient(args, env = {}, { onRequest } = {}) {
  const child = spawn(process.execPath, [cli, ...args], { stdio: ['pipe', 'pipe', 'pipe'], env: { ...process.env, ...env } });
  const reader = createInterface({ input: child.stdout });
  const pending = new Map();
  let serial = 0;
  let stderr = '';
  const serverRequests = [];
  const notifications = [];
  child.stderr.on('data', data => { stderr += data; });
  reader.on('line', line => {
    const value = JSON.parse(line);
    if (typeof value.method === 'string') {
      if (value.id === undefined) { notifications.push(value); return; }
      serverRequests.push(value);
      void Promise.resolve(onRequest?.(value)).then(answer => { if (answer !== undefined) send({ id: value.id, ...answer }); });
      return;
    }
    const request = pending.get(value.id);
    if (request) { clearTimeout(request.timeout); pending.delete(value.id); request.resolve(value); }
  });
  const exited = new Promise(resolve => child.once('exit', (code, signal) => { resolve({ code, signal, stderr }); for (const request of pending.values()) { clearTimeout(request.timeout); request.reject(new Error(`MCP exited ${code}: ${stderr}`)); } }));
  const send = value => child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...value })}\n`);
  function request(method, params = {}) {
    const id = ++serial;
    const response = new Promise((resolve, reject) => { pending.set(id, { resolve, reject, timeout: setTimeout(() => reject(new Error(`MCP timeout ${method}: ${stderr}`)), 25000) }); });
    send({ id, method, params });
    return { id, response };
  }
  return {
    child, request, send, serverRequests, notifications,
    async initialize(capabilities = {}, protocolVersion = '2025-06-18') { return (await request('initialize', { protocolVersion, clientInfo: { name: 'fixture', version: '1' }, capabilities }).response).result; },
    async call(name, args = {}) { return (await request('tools/call', { name, arguments: args }).response).result; },
    async close() { child.stdin.end(); return exited; },
  };
}
