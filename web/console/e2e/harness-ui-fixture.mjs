// UI-only smoke against a built console. API fixtures do not qualify runtime or payments.
import { chromium, expect } from '@playwright/test';
import { mkdir, writeFile } from 'node:fs/promises';

const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5197';
const out = process.env.HEARTH_UI_SMOKE_OUT ?? '/private/tmp/hearth-universal-ui-smoke';
const browser = await chromium.launch({ executablePath: process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless: true });
const thread = {
  id: 'th1', team_id: 't', machine_id: 'm', started_by: 'u1', title: 'Research workspace',
  model: 'chat', provider: 'builtin', mode: 'ask', state: 'idle', token_budget: null, tokens_used: 1200,
  created_at_unix: 1800000000, updated_at_unix: 1800000000, workdir: '/workspace', verify: null,
  last_seq: 2, requires_workspace_migration: false, requires_verify_review: false,
  team: 'acme', machine: 'dev', parent_thread_id: null, depth: 0, routine_id: null,
  routine_name: null, teammate_id: null, teammate_handle: null, preamble: null,
};
const machine = { id: 'm', team_id: 't', name: 'dev', state: 'running', my_role: 'owner', can_share: true, vcpus: 2, mem_mib: 2048, disk_gib: 10 };
const me = { user: { id: 'u1', email: 'alice@example.test', display_name: 'Alice', instance_admin: false, issuer: 'https://idp.test' }, teams: [{ slug: 'acme', name: 'Acme', role: 'owner' }], login: 'alice' };
const events = [
  { seq: 1, at_unix: 1, actor_kind: 'user', actor_user: 'u1', kind: 'user.message', payload: { text: 'Compare these research results.' } },
  { seq: 2, at_unix: 2, actor_kind: 'agent', actor_user: null, kind: 'assistant.message', payload: { text: 'The workspace is ready. Switch interface layouts while keeping this conversation and your draft.\n\n| Measure | Result |\n| --- | --- |\n| Sources | 12 |\n| Reports | 3 |' } },
];
const results = [];
await mkdir(out, { recursive: true });
try {
  for (const [name, width, height] of [['desktop', 1440, 1000], ['phone', 390, 844]]) {
    const context = await browser.newContext({ viewport: { width, height } });
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    let preference = { profile_id: 'hearth', revision: null };
    await page.route('**/api/v1/**', async route => {
      const request = route.request();
      const path = new URL(request.url()).pathname;
      if (path.endsWith('/events')) return route.fulfill({ contentType: 'text/event-stream', body: events.map(event => `event: event\ndata: ${JSON.stringify(event)}\n\n`).join('') });
      let body = [];
      if (path === '/api/v1/me') body = me;
      else if (path === '/api/v1/csrf') body = { csrf: 'ui-fixture' };
      else if (path === '/api/v1/me/notifications') body = { unread: 0, items: [] };
      else if (path === '/api/v1/ui-profiles') body = { profiles: [] };
      else if (path === '/api/v1/me/ui-preferences') { if (request.method() === 'PUT') preference = request.postDataJSON(); body = preference; }
      else if (path === '/api/v1/wallets') body = { available: false, wallets: [] };
      else if (path === '/api/v1/models') body = { models: ['chat'], default: 'chat' };
      else if (path === '/api/v1/teams/acme/threads') body = [thread];
      else if (path === '/api/v1/threads/th1') body = thread;
      else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
      else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{ id: 'builtin', display_name: 'Built-in', availability: { state: 'available' } }];
      return route.fulfill({ contentType: 'application/json', body: JSON.stringify(body) });
    });
    try {
      await page.goto(`${base}/chat/th1`);
      const composer = page.getByRole('textbox', { name: 'Message', exact: true });
      await expect(composer).toBeVisible();
      await composer.fill('Keep this draft across layouts');
      for (const profile of ['hearth', 'chatgpt-style', 'claude-style', 'workbench']) {
        const picker = page.getByRole('combobox', { name: 'Interface', exact: true });
        await expect(picker).toBeEnabled();
        await picker.selectOption(profile);
        await expect(page.locator(`[data-interface="${profile}"]`)).toBeVisible();
        await expect(composer).toHaveValue('Keep this draft across layouts');
        const geometry = await page.getByRole('button', { name: 'Send', exact: true }).evaluate(element => {
          const chain = [];
          for (let node = element; node; node = node.parentElement) {
            const box = node.getBoundingClientRect(), css = getComputedStyle(node);
            chain.push({ tag: node.tagName, class: node.className, top: box.top, bottom: box.bottom, height: box.height, overflow: css.overflow, display: css.display, rows: css.gridTemplateRows, position: css.position });
          }
          return chain;
        });
        await writeFile(`${out}/${name}-${profile}-geometry.json`, JSON.stringify(geometry, null, 2));
        await page.screenshot({ path: `${out}/${name}-${profile}.png`, fullPage: true });
        await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeInViewport();
        await expect(page.getByRole('region', { name: 'Hearth session controls' })).toBeVisible();
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
        expect(overflow, `${name}/${profile} sideways overflow`).toBeLessThanOrEqual(1);
        await page.screenshot({ path: `${out}/${name}-${profile}.png`, fullPage: true });
        results.push(`${name}/${profile}: draft, controls, no sideways overflow`);
      }
      expect(errors).toEqual([]);
    } finally { await context.close(); }
  }
  await writeFile(`${out}/results.json`, JSON.stringify({ scope: 'built console with mocked API only', results }, null, 2));
  console.log(`PASS ${results.length} built-console UI scenarios; runtime/payment qualification excluded. Screens: ${out}`);
} finally { await browser.close(); }
