// Screenshots of the thread page's side panel against a built console with
// mocked API data. Run from web/console with `vite preview` on 5197; writes
// PNGs to SHOTS_OUT. Checks: the rail on wide screens, each tab, the wider
// conversation, no sideways overflow, and the sheet on a phone.
import { chromium, expect } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { thread, machine, me, events } from './e2e/harness-fixture-data.mjs';

const base = 'http://127.0.0.1:5197';
const out = process.env.SHOTS_OUT ?? '/tmp/shots-panel';
await mkdir(out, { recursive: true });
const status = [' M crates/hearth-control/src/tools/desktop.rs', ' M web/console/src/pages/ThreadView.tsx',
  '?? web/console/src/harness/WorkspacePanel.tsx', ' M web/console/src/styles.css'];
const snapshot = { seq: 3, at_unix: 3, actor_kind: 'agent', actor_user: null, kind: 'changes.snapshot',
  payload: { repo: true, top: '/workspace/hearth', branch: 'feat/desktop', head: 'abc1234', base: 'def5678', commits: [], status, diff: '' } };
const journal = [...events, snapshot];
const child = { ...thread, id: 'th2', title: 'Check the console tests', parent_thread_id: 'th1', state: 'running', tokens_used: 18200 };
const browser = await chromium.launch({ executablePath: process.env.HEARTH_CHROME_PATH, headless: true });
const problems = [];
const noOverflow = async (page, name) => {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  if (overflow > 1) problems.push(`${name}: sideways overflow ${overflow}`);
};
try {
  for (const [name, width, height, scheme] of [['desktop-dark', 1440, 900, 'dark'], ['desktop-light', 1280, 800, 'light'], ['phone-light', 390, 844, 'light']]) {
    const context = await browser.newContext({ viewport: { width, height }, colorScheme: scheme });
    const page = await context.newPage();
    page.on('pageerror', (e) => problems.push(`${name}: ${e.message}`));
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
      else if (path === '/api/v1/teams/acme/threads') body = [{ ...thread, last_seq: journal.length }, child];
      else if (path === '/api/v1/teams/acme/machines/dev/threads') body = [{ ...thread, last_seq: journal.length }, child];
      else if (path === '/api/v1/threads/th1') body = { ...thread, last_seq: journal.length };
      else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
      else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{ id: 'builtin', display_name: 'Built-in', availability: { state: 'available' } }];
      return route.fulfill({ contentType: 'application/json', body: JSON.stringify(body) });
    });
    await page.goto(`${base}/chat/th1`);
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeVisible();
    await page.waitForTimeout(300);
    const phone = width < 1024;
    if (!phone) {
      const rail = page.getByRole('navigation', { name: 'Side panel' });
      await expect(rail).toBeVisible();
      const column = await page.evaluate(() => document.querySelector('.timeline .journal')?.getBoundingClientRect().width ?? 0);
      if (column <= 736) problems.push(`${name}: the conversation is still ${Math.round(column)}px wide`);
      await page.screenshot({ path: `${out}/closed-${name}.png` });
      await noOverflow(page, `${name} closed`);
      for (const tab of ['Files', 'Agents', 'Tasks', 'Artifacts']) {
        await (tab === 'Files' ? page.getByRole('button', { name: 'Open Files', exact: true }) : page.getByRole('tab', { name: tab, exact: true })).click();
        await expect(page.getByRole('tab', { name: new RegExp(`^${tab}`) })).toHaveAttribute('aria-selected', 'true');
        if (tab === 'Agents' && !(await page.getByRole('link', { name: 'Check the console tests' }).count())) problems.push(`${name}: subagent not listed`);
        if (!(await page.getByLabel('Thread status').count())) problems.push(`${name}: no status bar`);
        await page.screenshot({ path: `${out}/${tab.toLowerCase()}-${name}.png` });
        await noOverflow(page, `${name} ${tab}`);
      }
      const panel = await page.evaluate(() => document.querySelector('.workspace-panel').getBoundingClientRect().width);
      if (panel < 300) problems.push(`${name}: panel only ${Math.round(panel)}px`);
    } else {
      if (await page.getByRole('navigation', { name: 'Side panel' }).count()) problems.push(`${name}: rail shown on a phone`);
      // On a phone the header keeps only the session menu: the panel opens from it.
      await page.getByRole('button', { name: 'Session details', exact: true }).click();
      await page.getByRole('button', { name: /^Side panel/ }).click();
      await expect(page.getByRole('tab', { name: /^Files/ })).toBeVisible();
      await page.screenshot({ path: `${out}/files-${name}.png` });
      await page.getByRole('tab', { name: 'Agents', exact: true }).click();
      await page.screenshot({ path: `${out}/agents-${name}.png` });
      await noOverflow(page, `${name} sheet`);
    }
    await context.close();
  }
} finally { await browser.close(); }
console.log(problems.length ? `PROBLEMS\n${problems.join('\n')}` : 'OK: rail, four tabs, wider conversation, no overflow, phone sheet');
