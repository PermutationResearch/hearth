// Screenshots of the composer's changed-file mention against a built console
// with mocked API data. Run from web/console with `vite preview` on 5197;
// writes PNGs to SHOTS_OUT.
import { chromium, expect } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { thread, machine, me, events } from './e2e/harness-fixture-data.mjs';

const base = 'http://127.0.0.1:5197';
const out = process.env.SHOTS_OUT ?? '/tmp/shots-files';
await mkdir(out, { recursive: true });
const status = [' M crates/hearth-control/src/service/usage.rs', ' M web/console/src/harness/Composer.tsx',
  '?? web/console/src/harness/FilePicker.tsx', ' M web/console/src/styles.css', 'A  docs/operations/placement-and-quotas.md',
  ' D scripts/old-sync.sh', ' M README.md'];
const snapshot = { seq: 3, at_unix: 3, actor_kind: 'agent', actor_user: null, kind: 'changes.snapshot',
  payload: { repo: true, top: '/workspace/hearth', branch: 'feat/x', head: 'abc1234', base: 'def5678', commits: [], status, diff: '' } };
const browser = await chromium.launch({ executablePath: process.env.HEARTH_CHROME_PATH, headless: true });
const problems = [];
try {
  for (const [name, width, height, scheme] of [['desktop-dark', 1440, 900, 'dark'], ['phone-light', 390, 844, 'light']]) {
    for (const withFiles of [true, false]) {
      const context = await browser.newContext({ viewport: { width, height }, colorScheme: scheme });
      const page = await context.newPage();
      page.on('pageerror', (e) => problems.push(`${name}: ${e.message}`));
      const journal = withFiles ? [...events, snapshot] : events;
      await page.route('**/api/v1/**', async (route) => {
        const path = new URL(route.request().url()).pathname;
        if (path.endsWith('/events')) return route.fulfill({ contentType: 'text/event-stream', body: journal.map((e) => `event: event\ndata: ${JSON.stringify(e)}\n\n`).join('') });
        let body = [];
        if (path === '/api/v1/me') body = me;
        else if (path === '/api/v1/csrf') body = { csrf: 'x' };
        else if (path === '/api/v1/me/notifications') body = { unread: 0, items: [] };
        else if (path === '/api/v1/ui-profiles') body = { profiles: [] };
        else if (path === '/api/v1/me/ui-preferences') body = { profile_id: 'hearth', revision: null };
        else if (path === '/api/v1/wallets') body = { available: false, wallets: [] };
        else if (path === '/api/v1/payment-services') body = { available: false, services: [] };
        else if (path === '/api/v1/models') body = { models: ['chat'], default: 'chat' };
        else if (path === '/api/v1/teams/acme/threads') body = [{ ...thread, last_seq: journal.length }];
        else if (path === '/api/v1/threads/th1') body = { ...thread, last_seq: journal.length };
        else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
        else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{ id: 'builtin', display_name: 'Built-in', availability: { state: 'available' } }];
        return route.fulfill({ contentType: 'application/json', body: JSON.stringify(body) });
      });
      await page.goto(`${base}/chat/th1`);
      await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible();
      const mention = page.getByRole('button', { name: 'Mention a changed file', exact: true });
      if (!withFiles) {
        await page.waitForTimeout(400);
        if (await mention.count()) problems.push(`${name}: mention shown without files`);
        if (await page.getByText(/recorded file/i).count()) problems.push(`${name}: old disclosure still shown`);
        await page.screenshot({ path: `${out}/composer-no-files-${name}.png` });
      } else {
        await expect(mention).toBeVisible();
        await page.screenshot({ path: `${out}/composer-${name}.png` });
        await mention.click();
        await page.getByRole('searchbox', { name: 'Search changed files' }).fill('console');
        const visible = await page.getByRole('searchbox', { name: 'Search changed files' }).evaluate((el) => {
          const box = el.getBoundingClientRect();
          return document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2) === el;
        });
        if (!visible) problems.push(`${name}: the search box is covered or clipped`);
        const inside = await page.evaluate(() => {
          const tray = document.querySelector('.file-picker').getBoundingClientRect();
          const box = document.querySelector('.composer').getBoundingClientRect();
          return tray.left > box.left && tray.right < box.right;
        });
        if (!inside) problems.push(`${name}: the tray touches or crosses the composer edge`);
        await page.screenshot({ path: `${out}/composer-search-${name}.png` });
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
        if (overflow > 1) problems.push(`${name}: sideways overflow ${overflow}`);
        await page.getByRole('button', { name: 'web/console/src/harness/FilePicker.tsx', exact: true }).click();
        const value = await page.getByRole('textbox', { name: 'Message', exact: true }).inputValue();
        if (!value.includes('`file:"web/console/src/harness/FilePicker.tsx"`')) problems.push(`${name}: token not inserted: ${value}`);
        await page.screenshot({ path: `${out}/composer-picked-${name}.png` });
      }
      await context.close();
    }
  }
} finally { await browser.close(); }
console.log(problems.length ? `PROBLEMS\n${problems.join('\n')}` : 'OK: no page errors, no sideways overflow, token inserted, hidden without files');
