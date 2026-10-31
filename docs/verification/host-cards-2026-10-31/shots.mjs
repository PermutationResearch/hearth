// Screenshots of the compact thread header and the Hosts page against a built
// console with mocked API data (no control plane). Run from web/console with
// `vite preview` serving dist on 5197; writes PNGs to SHOTS_OUT.
import { chromium, expect } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { thread, machine, me, events } from './e2e/harness-fixture-data.mjs';

const base = 'http://127.0.0.1:5197';
const out = process.env.SHOTS_OUT ?? '/tmp/shots';
await mkdir(out, { recursive: true });
const admin = { ...me, user: { ...me.user, instance_admin: true } };
const now = Math.floor(Date.now() / 1000);
const hosts = [
  { name: 'hearth', schedulable: true, vcpus: 4, mem_mib: 2368, disk_gib: 22, capacity_source: 'reported',
    machines: 2, running: 1, vcpus_allocated: 3, mem_mib_allocated: 1280, disk_gib_allocated: 6,
    cpu_percent: 12.5, cpu_recent: [3, 4, 2.5, 6, 12, 8, 5, 9, 14, 11, 7, 12.5], memory_bytes: 820 * 2 ** 20,
    pool_available_bytes: 21.8 * 2 ** 30, pool_sampled_at_unix: now - 20, pool_stale: false,
    sampled_at_unix: now - 9, build: '87fae29', host_build: 'same' },
  { name: 'hbfleet01', schedulable: false, vcpus: 2, mem_mib: 3072, disk_gib: 24, capacity_source: 'set',
    machines: 3, running: 0, vcpus_allocated: 3, mem_mib_allocated: 768, disk_gib_allocated: 6,
    cpu_percent: 0, cpu_recent: [], memory_bytes: 0, pool_available_bytes: 2.1 * 2 ** 30,
    pool_sampled_at_unix: now - 3600, pool_stale: true, sampled_at_unix: null, build: '2c4fb8e', host_build: 'different' },
];
const browser = await chromium.launch({ executablePath: process.env.HEARTH_CHROME, headless: true });
try {
  for (const [name, width, height, scheme] of [['desktop-dark', 1440, 900, 'dark'], ['phone-light', 390, 844, 'light'], ['desktop-light', 1440, 900, 'light']]) {
    const context = await browser.newContext({ viewport: { width, height }, colorScheme: scheme });
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/v1/**', async route => {
      const path = new URL(route.request().url()).pathname;
      if (path.endsWith('/events')) return route.fulfill({ contentType: 'text/event-stream', body: events.map(e => `event: event\ndata: ${JSON.stringify(e)}\n\n`).join('') });
      const running = { ...thread, title: 'Try two of your tools. First call machine_status and tell me in one line what is low', state: 'running', tokens_used: 9566 };
      const body = path === '/api/v1/me' ? admin
        : path === '/api/v1/csrf' ? { csrf: 'shots' }
        : path === '/api/v1/me/notifications' ? { unread: 0, items: [] }
        : path === '/api/v1/ui-profiles' ? { profiles: [] }
        : path === '/api/v1/me/ui-preferences' ? { profile_id: 'hearth', revision: null }
        : path === '/api/v1/wallets' ? { available: false, wallets: [] }
        : path === '/api/v1/payment-services' ? { available: false, services: [] }
        : path === '/api/v1/models' ? { models: ['chat'], default: 'chat' }
        : path === '/api/v1/teams/acme/threads' ? [running]
        : path === '/api/v1/threads/th1' ? running
        : path === '/api/v1/teams/acme/machines/dev' ? machine
        : path === '/api/v1/hosts' ? hosts
        : [];
      return route.fulfill({ contentType: 'application/json', body: JSON.stringify(body) });
    });
    await page.goto(`${base}/chat/th1`);
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Stop session' })).toBeVisible();
    const head = page.locator('.chat-head');
    console.log(`${name}: header ${Math.round((await head.boundingBox()).height)} px tall`);
    await page.screenshot({ path: `${out}/thread-${name}.png` });
    await page.getByRole('button', { name: 'Session details' }).click();
    await expect(page.getByRole('region', { name: 'Session details' })).toBeVisible();
    await page.screenshot({ path: `${out}/thread-${name}-menu.png` });
    await page.goto(`${base}/hosts`);
    await expect(page.getByRole('heading', { name: 'hearth' })).toBeVisible();
    await page.screenshot({ path: `${out}/hosts-${name}.png`, fullPage: true });
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    console.log(`${name}: hosts sideways overflow ${overflow}px; page errors ${JSON.stringify(errors)}`);
    await context.close();
  }
} finally { await browser.close(); }
