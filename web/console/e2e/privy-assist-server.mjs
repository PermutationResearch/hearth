// Stable loopback fixture for authorized computer-use wallet qualification.
// Hearth data is simulated; all writes are refused before signing/payment.
import { createServer } from 'node:http';
import { readFile } from 'node:fs/promises';
import { resolve, sep } from 'node:path';
import { thread, machine, me, events } from './harness-fixture-data.mjs';

const build = resolve(process.env.HEARTH_PRIVY_UI_DIST ?? '/private/tmp/hearth-privy-console-dist');
const rust = await readFile(new URL('../../../crates/hearth-control/src/console.rs', import.meta.url), 'utf8');
const policy = rust.split('pub const PRIVY_CSP: &str = "')[1]?.split('";')[0]?.replace(/\\\r?\n\s*/g, '');
if (!policy) throw new Error('Missing Rust Privy policy');
const server = createServer(async (request, response) => {
  const url = new URL(request.url, 'http://127.0.0.1:5199');
  const json = (body, status = 200) => response.writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store' }).end(JSON.stringify(body));
  if (request.method !== 'GET') return json({ error: 'Wallet qualification fixture: Hearth writes are disabled.' }, 403);
  const path = url.pathname;
  if (path.startsWith('/api/v1/')) {
    if (path.endsWith('/events')) return response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-store' }).end(events.map(event => `event: event\ndata: ${JSON.stringify(event)}\n\n`).join(''));
    const bodies = {
      '/api/v1/me': { ...me, user: { ...me.user, id: 'wallet-qualification-viewer', display_name: 'Wallet qualification' } },
      '/api/v1/me/notifications': { unread: 0, items: [] },
      '/api/v1/ui-profiles': { profiles: [] },
      '/api/v1/me/ui-preferences': { profile_id: 'hearth', revision: null },
      '/api/v1/wallets': { available: true, wallets: [] },
      '/api/v1/payment-services': { available: false, services: [] },
      '/api/v1/threads/th1/purchases': { purchases: [] },
      '/api/v1/models': { models: ['chat'], default: 'chat' },
      '/api/v1/teams/acme/threads': [thread],
      '/api/v1/threads/th1': thread,
      '/api/v1/teams/acme/machines/dev': machine,
      '/api/v1/teams/acme/machines/dev/providers': [{ id: 'builtin', display_name: 'Built-in', availability: { state: 'available' } }],
    };
    return Object.hasOwn(bodies, path) ? json(bodies[path]) : json([]);
  }
  try {
    let file = resolve(build, `.${decodeURIComponent(path)}`);
    if (file !== build && !file.startsWith(build + sep)) return response.writeHead(404).end();
    if (!file.split('/').at(-1).includes('.')) file = resolve(build, 'index.html');
    const bytes = await readFile(file);
    const mime = { html: 'text/html', js: 'text/javascript', css: 'text/css', json: 'application/json', svg: 'image/svg+xml', woff2: 'font/woff2' }[file.split('.').at(-1)] ?? 'application/octet-stream';
    response.writeHead(200, { 'content-type': mime, 'content-security-policy': policy, 'cache-control': 'no-store' }).end(bytes);
  } catch { response.writeHead(404).end(); }
});
server.listen(5199, '127.0.0.1', () => console.log('Qualification UI: http://127.0.0.1:5199/chat/th1 · fixture Hearth writes disabled · no automatic browser or wallet actions'));
for (const signal of ['SIGINT', 'SIGTERM']) process.once(signal, () => {
  server.closeAllConnections();
  server.close(error => { if (error) process.exitCode = 1; });
});
