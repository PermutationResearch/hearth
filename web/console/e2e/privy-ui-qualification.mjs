// Live Privy SDK and email-entry UI, with fixture Hearth APIs. The fixture runner
// submits no login, email, wallet creation, signature or transfer. The optional
// authorized interactive phase permits sign-in/creation; Hearth writes stay disabled.
import { chromium, expect } from '@playwright/test';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve, sep } from 'node:path';
import { thread, machine, me, events } from './harness-fixture-data.mjs';

const build = resolve(process.env.HEARTH_PRIVY_UI_DIST ?? '/private/tmp/hearth-privy-console-dist');
const out = process.env.HEARTH_PRIVY_UI_OUT ?? '/private/tmp/hearth-privy-ui-qualification';
const interactive = process.env.HEARTH_PRIVY_UI_INTERACTIVE === '1';
const port = Number(process.env.HEARTH_PRIVY_UI_PORT ?? 5199);
const origin = `http://127.0.0.1:${port}`;
const rust = await readFile(new URL('../../../crates/hearth-control/src/console.rs', import.meta.url), 'utf8');
const policy = rust.split('pub const PRIVY_CSP: &str = "')[1]?.split('";')[0]?.replace(/\\\r?\n\s*/g, '');
if (!policy) throw new Error('Missing Rust Privy policy');
const server = createServer(async (request, response) => {
  try {
    let path = resolve(build, `.${decodeURIComponent(new URL(request.url, 'http://localhost').pathname)}`);
    if (path !== build && !path.startsWith(build + sep)) return response.writeHead(404).end();
    if (!path.split('/').at(-1).includes('.')) path = resolve(build, 'index.html');
    const content = await readFile(path);
    const mime = { html: 'text/html', js: 'text/javascript', css: 'text/css', json: 'application/json', svg: 'image/svg+xml', woff2: 'font/woff2' }[path.split('.').at(-1)] ?? 'application/octet-stream';
    response.writeHead(200, { 'content-type': mime, 'content-security-policy': policy }).end(content);
  } catch { response.writeHead(404).end(); }
});
let browser;
try {
  server.listen(port, '127.0.0.1'); await once(server, 'listening');
  browser = await chromium.launch({ executablePath: process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless: !interactive });
  await qualify(browser);
} finally {
  await browser?.close(); server.closeAllConnections();
  await new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
}

async function qualify(browser) {
  const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
  const page = await context.newPage();
  const failures = [], violations = [], authRequests = [], dispatched = [], diagnostics = [];
  page.on('pageerror', error => failures.push(error.message));
  page.on('console', message => {
    if (['error', 'warning'].includes(message.type()) && diagnostics.length < 100) diagnostics.push({ type: message.type(), message: message.text().slice(0, 600) });
  });
  page.on('requestfailed', request => {
    if (diagnostics.length < 100) diagnostics.push({ type: 'requestfailed', path: new URL(request.url()).pathname, error: request.failure()?.errorText });
  });
  page.on('request', request => {
    const url = new URL(request.url());
    if (!url.hostname.endsWith('privy.io')) return;
    authRequests.push({ method: request.method(), path: url.pathname });
    if (request.method() === 'POST' && /passwordless|wallets|rpc/.test(url.pathname)) dispatched.push(url.pathname);
  });
  await page.exposeFunction('recordPolicyViolation', event => violations.push(event));
  await page.addInitScript(() => document.addEventListener('securitypolicyviolation', event => {
    window.recordPolicyViolation({ directive: event.effectiveDirective, blocked: event.blockedURI });
  }));
  let preference = { profile_id: 'hearth', revision: null };
  let manualStage = 'loading-fixture';
  await page.route('**/api/v1/**', async route => {
    const url = new URL(route.request().url()), path = url.pathname;
    if (url.origin !== origin) return route.continue();
    if (interactive && route.request().method() !== 'GET') return route.fulfill({ status: 403, contentType: 'application/json', body: JSON.stringify({ error: 'This manual wallet fixture cannot link ownership or execute purchases.' }) });
    if (path.endsWith('/events')) return route.fulfill({ contentType: 'text/event-stream', body: events.map(event => `event: event\ndata: ${JSON.stringify(event)}\n\n`).join('') });
    let body = [];
    if (path === '/api/v1/me') body = interactive ? { ...me, user: { ...me.user, id: 'wallet-qualification-viewer', name: 'Wallet qualification' } } : me;
    else if (path === '/api/v1/csrf') body = { csrf: 'qualification' };
    else if (path === '/api/v1/me/notifications') body = { unread: 0, items: [] };
    else if (path === '/api/v1/ui-profiles') body = { profiles: [] };
    else if (path === '/api/v1/me/ui-preferences') { if (route.request().method() === 'PUT') preference = route.request().postDataJSON(); body = preference; }
    else if (path === '/api/v1/wallets') body = { available: true, wallets: [] };
    else if (path === '/api/v1/payment-services') body = { available: false, services: [] };
    else if (path === '/api/v1/threads/th1/purchases') body = { purchases: [] };
    else if (path === '/api/v1/models') body = { models: ['chat'], default: 'chat' };
    else if (path === '/api/v1/teams/acme/threads') body = [thread];
    else if (path === '/api/v1/threads/th1') body = thread;
    else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
    else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{ id: 'builtin', display_name: 'Built-in', availability: { state: 'available' } }];
    return route.fulfill({ contentType: 'application/json', body: JSON.stringify(body) });
  });
  await mkdir(out, { recursive: true });
  try {
    await page.goto(`${origin}/chat/th1`);
    if (interactive) await page.evaluate(() => {
      const banner = document.createElement('div');
      banner.textContent = 'LIVE PRIVY WALLET QUALIFICATION · Hearth API data is simulated. Ownership links and purchases are disabled. This window closes when your public wallet address is ready.';
      Object.assign(banner.style, { position: 'fixed', bottom: '0', left: '0', right: '0', padding: '10px', background: '#fff1cc', color: '#222', zIndex: '100000', fontSize: '12px' });
      document.body.append(banner);
    });
    const composer = page.getByRole('textbox', { name: 'Message', exact: true });
    if (!interactive) {
      await expect(composer).toBeVisible();
      await composer.fill('Keep this draft while activating an embedded wallet');
    }
    await page.getByRole('button', { name: 'Wallet', exact: true }).click();
    manualStage = 'checking-disabled-ownership-link';
    if (interactive) {
      await expect(page.getByRole('button', { name: 'Payments', exact: true })).toHaveCount(0);
      const blocked = await page.evaluate(async () => (await fetch('/api/v1/wallets/challenges', { method: 'POST' })).status);
      expect(blocked, 'Ownership challenge must be refused before any signing handoff').toBe(403);
    }
    await page.getByRole('button', { name: 'Manage wallet', exact: true }).click();
    await expect(page.getByRole('combobox', { name: 'Wallet source', exact: true })).toBeVisible();
    expect(authRequests, 'SDK must stay unloaded before activation').toEqual([]);
    manualStage = 'activating-provider';
    await page.getByRole('combobox', { name: 'Wallet source', exact: true }).selectOption('embedded');
    await expect(page.getByRole('button', { name: 'Sign in to wallet', exact: true })).toBeVisible({ timeout: 60000 });
    if (!interactive) await expect(composer).toHaveValue('Keep this draft while activating an embedded wallet');
    manualStage = 'opening-email-entry';
    await page.getByRole('button', { name: 'Sign in to wallet', exact: true }).click();
    const email = page.locator('input[type="email"]').first();
    await expect(email).toBeVisible({ timeout: 30000 });
    await email.click();
    await expect(page.getByRole('region', { name: 'Wallet & payments', exact: true })).toBeVisible();
    await expect(email).toBeInViewport();
    await expect.poll(() => email.evaluate(element => {
      for (let node = element; node; node = node.parentElement) {
        if (Number(getComputedStyle(node).opacity) < 0.99) return false;
      }
      return true;
    })).toBe(true);
    if (!interactive) expect(dispatched, 'No email/login/wallet request may be submitted').toEqual([]);
    manualStage = 'checking-initialization';
    expect(failures).toEqual([]); expect(violations).toEqual([]);
    if (!interactive) {
      await page.screenshot({ path: `${out}/privy-email-entry.png`, fullPage: true });
      await writeFile(`${out}/result.json`, JSON.stringify({ at: new Date().toISOString(), scope: 'Real SDK/public app/email-entry; fixture Hearth APIs', authRequests, dispatched, failures, violations, diagnostics, authenticated: false, funds: 'none' }, null, 2));
      console.log('PASS live Privy initialization/email-entry with exact Rust CSP; no login, wallet or payment actions submitted.');
    }
    if (interactive) {
      manualStage = 'waiting-for-user-wallet';
      console.log('Waiting for authorized interactive sign-in and wallet creation/selection. The fixture runner submits no authentication or live ownership/payment requests.');
      await page.waitForFunction(() => {
        const address = document.querySelector('[data-wallet-address]')?.getAttribute('data-wallet-address');
        return /^0x[0-9a-f]{40}$/i.test(address ?? '');
      }, null, { timeout: 600000 });
      const addresses = await page.locator('[data-wallet-address]').evaluateAll(elements => elements.map(element => element.getAttribute('data-wallet-address')).filter(value => /^0x[0-9a-f]{40}$/i.test(value ?? '')));
      await writeFile(`${out}/user-wallet-ready.json`, JSON.stringify({ at: new Date().toISOString(), provider_authentication_completed: true, addresses, ownership_proof: 'not requested', signature: 'not requested', payment: 'not requested' }, null, 2));
      console.log('User-controlled wallet address available; ownership signatures and payments remain unqualified.');
    }
  } catch (error) {
    if (interactive) {
      await writeFile(`${out}/manual-status.json`, JSON.stringify({ completed: false, stage: manualStage, note: 'Manual provider qualification did not finish; no authentication or live ownership/payment request was submitted by automation.' }));
      throw new Error(`Manual wallet qualification did not finish at ${manualStage}. No automated authentication or payment was requested.`);
    }
    await page.screenshot({ path: `${out}/failure.png`, fullPage: true });
    await writeFile(`${out}/failure.json`, JSON.stringify({ error: error.message, failures, violations, authRequests, dispatched, diagnostics }, null, 2));
    throw error;
  } finally { await context.close(); }
}
