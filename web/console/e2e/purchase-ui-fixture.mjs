// Built UI + production SDK helper. API/authority are fixtures here; the real
// Rust/PostgreSQL broker is covered separately by purchase_gateway_e2e.rs.
import { chromium, expect } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { handleCommand } from '../../../adapters/payments/src/helper.ts';
import { canonical } from '../../../adapters/payments/src/helper-types.ts';
import { startPaymentFixture } from '../../../adapters/payments/tests/helper-fixture.ts';
import { thread, machine, me, events } from './harness-fixture-data.mjs';

const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5199';
const out = process.env.HEARTH_UI_SMOKE_OUT ?? '/private/tmp/hearth-purchase-ui-smoke';
const fixture = await startPaymentFixture();
const services = Object.values(fixture.services);
const browser = await chromium.launch({ executablePath: process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless: true });
const records = new Map();
const pure = value => JSON.parse(canonical(value));
const wallets = [...new Set(services.map(s => Number(s.network.slice(7))))].map(chain_id => ({ id: randomUUID(), address: fixture.address, chain_id }));
const results = [];
let walletActions = 0;
await mkdir(out, { recursive: true });
async function respond(route, body, status = 200) { return route.fulfill({ status, contentType: 'application/json', body: canonical(body) }); }
async function openWallet(page) {
  const button = page.getByRole('button', { name: 'Wallet', exact: true });
  if (await button.getAttribute('aria-expanded') !== 'true') await button.click();
}

async function purchases(route, path) {
  const request = route.request();
  if (path === '/api/v1/payment-services') return respond(route, { available: true, services: services.map(({ id, name, mode, protocol, network, asset, recipient, max_amount }) => ({ id, name, mode, protocol, network, asset, recipient, max_amount })) });
  if (path === '/api/v1/wallets') return respond(route, { available: true, wallets });
  if (path === '/api/v1/threads/th1/purchases') {
    if (request.method() === 'GET') return respond(route, { purchases: [...records.values()].map(record => record.view).reverse() });
    const input = request.postDataJSON();
    if (records.has(input.id)) return respond(route, records.get(input.id).view);
    const service = services.find(s => s.id === input.service_id), wallet = wallets.find(w => w.id === input.wallet_id);
    if (!service || !wallet || service.network !== `eip155:${wallet.chain_id}`) return respond(route, { error: 'wallet network mismatch' }, 400);
    const prepared = await handleCommand({ op: 'prepare', allow_loopback: true, purchase_id: input.id, service, wallet_address: wallet.address, arguments: input.arguments, resource: `${base}/mcp/th1/${input.id}` });
    const view = { id: input.id, thread_id: 'th1', service_id: service.id, service_name: service.name, mode: service.mode, protocol: service.protocol, wallet_id: wallet.id, wallet_address: wallet.address, chain_id: wallet.chain_id, state: 'quoted', quote: prepared.quote, retail: prepared.retail, signing: null, result: null, receipt: null, error: null };
    records.set(input.id, { service, prepared, view, dispatched: false });
    return respond(route, view);
  }
  if (!path.startsWith('/api/v1/purchases/')) return false;
  const [, , , , id, action] = path.split('/');
  const record = records.get(id);
  if (!record) return respond(route, { error: 'purchase absent' }, 404);
  if (action === 'approve') {
    if (record.view.state !== 'quoted') return respond(route, record.view);
    record.view.state = record.prepared.signing.broadcasts ? 'submitted' : 'approved';
    return respond(route, { ...record.view, signing: record.prepared.signing });
  }
  if (action === 'cancel') {
    record.view.state = record.view.state === 'submitted' ? 'uncertain' : 'cancelled';
    return respond(route, record.view);
  }
  if (action === 'submit') {
    if (record.dispatched) return respond(route, record.view);
    record.dispatched = true;
    record.view.state = 'submitted';
    const executed = await handleCommand({ op: 'execute', allow_loopback: true, purchase_id: id, service: record.service, wallet_address: record.view.wallet_address, prepared: record.prepared.prepared, proof: request.postDataJSON().proof });
    const fulfilled = executed.fulfillment === 'not_started'
      ? await handleCommand({ op: 'fulfill', allow_loopback: true, purchase_id: id, service: record.service, prepared: record.prepared.prepared }) : executed;
    Object.assign(record.view, { state: fulfilled.fulfillment === 'succeeded' ? 'completed' : 'failed', receipt: pure(executed.receipt), result: pure(fulfilled.result) });
    return respond(route, record.view);
  }
  return respond(route, record.view);
}

try {
  const variants = process.env.HEARTH_UI_DARK_ONLY ? [['desktop-dark',1440,1000,'dark']] : process.env.HEARTH_UI_PHONE_ONLY ? [['phone-light',390,844,'light']] : [['desktop-light',1440,1000,'light'],['phone-light',390,844,'light'],['desktop-dark',1440,1000,'dark'],['phone-dark',390,844,'dark']];
  for (const [size, width, height, colorScheme] of variants) {
    const context = await browser.newContext({ viewport: { width, height }, colorScheme });
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    let chainId = 84532;
    let dropMppProof = true;
    await page.exposeFunction('fixtureWallet', async input => {
      if (input.method === 'eth_accounts') return [fixture.address];
      if (input.method === 'eth_chainId') return `0x${chainId.toString(16)}`;
      if (input.method === 'eth_call') return '0x0';
      walletActions++;
      if (input.method === 'eth_signTypedData_v4') return fixture.account.signTypedData(JSON.parse(input.params[1]));
      if (input.method === 'eth_sendTransaction') return fixture.broadcast(input.params[0]);
      throw new Error('unexpected wallet action');
    });
    await page.addInitScript(() => { window.ethereum = { request: input => window.fixtureWallet(input) }; });
    let preference = { profile_id: 'hearth', revision: null };
    await page.route('**/api/v1/**', async route => {
      try {
        const path = new URL(route.request().url()).pathname;
        if (dropMppProof && path.endsWith('/submit') && route.request().postDataJSON()?.proof?.transaction_hash) {
          dropMppProof = false;
          return route.abort('failed');
        }
        if (path === '/api/v1/payment-services' || path === '/api/v1/wallets' || path === '/api/v1/threads/th1/purchases' || path.startsWith('/api/v1/purchases/')) return await purchases(route, path);
        if (path.endsWith('/events')) return route.fulfill({ contentType: 'text/event-stream', body: events.map(event => `event: event\ndata: ${JSON.stringify(event)}\n\n`).join('') });
        let body = [];
        if (path === '/api/v1/me') body = me;
        else if (path === '/api/v1/csrf') body = { csrf: 'ui-fixture' };
        else if (path === '/api/v1/me/notifications') body = { unread: 0, items: [] };
        else if (path === '/api/v1/ui-profiles') body = { profiles: [] };
        else if (path === '/api/v1/me/ui-preferences') { if (route.request().method() === 'PUT') preference = route.request().postDataJSON(); body = preference; }
        else if (path === '/api/v1/models') body = { models: ['chat'], default: 'chat' };
        else if (path === '/api/v1/teams/acme/threads') body = [thread];
        else if (path === '/api/v1/threads/th1') body = thread;
        else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
        else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{ id: 'builtin', display_name: 'Built-in', availability: { state: 'available' } }];
        return respond(route, body);
      } catch (error) { errors.push(error.message); return respond(route, { error: error.message }, 500); }
    });
    try {
      await page.goto(`${base}/chat/th1`);
      const composer = page.getByRole('textbox', { name: 'Message', exact: true });
      await expect(composer).toBeVisible();
      await composer.fill('Keep my draft while purchasing data');
      let recovered = false;
      for (const profile of ['hearth', 'chatgpt-style', 'claude-style', 'workbench']) {
        const before = walletActions;
        await page.getByRole('combobox', { name: 'Interface', exact: true }).selectOption(profile);
        await expect(page.locator(`[data-interface="${profile}"]`)).toBeVisible();
        await expect(composer).toHaveValue('Keep my draft while purchasing data');
        await openWallet(page);
        await expect(page.getByRole('button', { name: 'Payments', exact: true })).toBeInViewport();
        await page.getByRole('button', { name: 'Payments', exact: true }).click();
        const dialog = page.getByRole('dialog', { name: 'Payments', exact: true });
        await expect(dialog).toBeVisible();
        const colors = await dialog.evaluate(d => ({ text: getComputedStyle(d).color, background: getComputedStyle(d).backgroundColor }));
        const luminance = color => color.match(/[\d.]+/g).slice(0,3).map(Number).map(v => v/255).map(v => v <= 0.04045 ? v/12.92 : ((v+0.055)/1.055)**2.4).reduce((n,v,i) => n+v*[0.2126,0.7152,0.0722][i],0);
        const text = luminance(colors.text), background = luminance(colors.background);
        expect((Math.max(text,background)+0.05)/(Math.min(text,background)+0.05), `${size}/${profile} payment text contrast`).toBeGreaterThanOrEqual(4.5);
        expect(walletActions).toBe(before);
        if (profile === 'chatgpt-style') {
          for (const service of services) {
            chainId = Number(service.network.slice(7));
            await dialog.getByRole('combobox').nth(0).selectOption(service.id);
            await dialog.getByRole('combobox', { name: 'Payer wallet' }).selectOption(wallets.find(w => w.chain_id === chainId).id);
            await dialog.getByRole('textbox', { name: 'Tool arguments (JSON)' }).fill('{"query":"Chrome acceptance"}');
            const prior = walletActions;
            await dialog.getByRole('button', { name: 'Get quote', exact: true }).click();
            const card = dialog.getByRole('article', { name: `${service.name} purchase`, exact: true }).first();
            const pay = card.getByRole('button', { name: 'Approve and pay', exact: true });
            await expect(pay).toBeEnabled();
            await expect(card.locator('.purchase-total')).toBeVisible();
            for (const term of await card.locator('.purchase-terms dd.mono').all()) await expect(term).toBeVisible();
            expect(walletActions).toBe(prior);
            await pay.scrollIntoViewIfNeeded();
            await expect(pay).toBeInViewport();
            await pay.click();
            if (service.protocol === 'mpp' && !recovered) {
              await expect(card.getByRole('status')).toHaveText('Payment uncertain', { timeout: 10_000 });
              await page.reload();
              await expect(composer).toBeVisible();
              // Unsent text is memory-only; this reload tests transfer recovery.
              await composer.fill('Keep my draft while purchasing data');
              await openWallet(page);
              await page.getByRole('button', { name: 'Payments', exact: true }).click();
              await dialog.getByRole('button', { name: 'Recover payment', exact: true }).click();
              recovered = true;
              results.push(`${size}/MPP: dropped proof -> reload -> recover without another wallet action`);
            }
            await expect(card.getByRole('status')).toHaveText('Completed', { timeout: 30_000 });
            expect(walletActions).toBe(prior + 1);
            await expect(card.getByText('Payment receipt', { exact: true })).toBeVisible();
            await expect(card.getByText('Tool result', { exact: true })).toBeVisible();
            results.push(`${size}/${service.mode}/${service.protocol}: quote -> one wallet action -> verified fixture settlement -> result`);
          }
        }
        await page.screenshot({ path: `${out}/${size}-${profile}.png`, fullPage: true });
        expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1);
        await dialog.getByRole('button', { name: 'Close', exact: true }).click();
        results.push(`${size}/${profile}: payment controls reachable; draft preserved`);
      }
      expect(errors).toEqual([]);
    } finally { await context.close(); }
  }
  expect(walletActions).toBe(variants.length * 4);
  await writeFile(`${out}/results.json`, canonical({ scope: 'built UI + production SDK helper; fixture API, ephemeral wallet/local chain/vendor; no live funds', walletActions, counts: fixture.counts, results }));
  console.log(`PASS ${results.length} Chrome scenarios and ${walletActions} explicit wallet actions; no live funds. Screens: ${out}`);
} finally { await browser.close(); await fixture.close(); }
