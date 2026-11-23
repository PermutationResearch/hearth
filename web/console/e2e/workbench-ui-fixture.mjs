// Built-console UI fixture only; no provider, SSH, publication or live service.
import {chromium, expect} from '@playwright/test';
import {mkdir, writeFile} from 'node:fs/promises';
import {thread, machine, me, events} from './harness-fixture-data.mjs';
const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5197';
const out = process.env.HEARTH_UI_SMOKE_OUT ?? '/private/tmp/hearth-workbench-design/browser';
const snapshot = {repo: true, branch: 'work', head: 'a', base: 'b', status: [' M a.txt'], truncated: false,
  diff: 'diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,2 @@\n base\n+new\n'};
const task = {id: 2, title: 'Check orders', status: 'open'};
const specs = {snapshot: {seq: 4, at: 1800000000, byPerson: 'u1', snapshot: {
  format: 'hearth.specs.v1', files: 1, bytes: 20, issues: [], truncated: false,
  nodes: [{id: 'orders', type: 'contract', title: 'Order rules', status: 'active', path: 'SPEC.md',
    sha256: 'a'.repeat(64), parent: null, depends_on: ['authorization'], tags: [], body: 'Only verified candidates publish.', content: 'fixture'}],
}}};
const captured = [...events, {seq: 3, at_unix: 1800000003, actor_kind: 'user', actor_user: 'u1', kind: 'changes.snapshot', payload: snapshot}];
const browser = await chromium.launch({executablePath: process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless: true});
await mkdir(out, {recursive: true});
const results = [];
try {
  for (const [name, width, height] of [['desktop', 1440, 1000], ['phone', 390, 844]]) {
    const context = await browser.newContext({viewport: {width, height}});
    const page = await context.newPage();
    const comments = [], posts = [], errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/v1/**', async route => {
      const request = route.request(), path = new URL(request.url()).pathname;
      if (request.method() === 'POST') posts.push(path);
      if (path.endsWith('/events')) return route.fulfill({contentType: 'text/event-stream', body: captured.map(event => `event: event\ndata: ${JSON.stringify(event)}\n\n`).join('')});
      let body = [];
      if (path === '/api/v1/me') body = me;
      else if (path.endsWith('/csrf')) body = {csrf: 'ui-fixture'};
      else if (path.endsWith('/me/notifications')) body = {unread: 0, items: []};
      else if (path.endsWith('/ui-profiles')) body = {profiles: []};
      else if (path.endsWith('/me/ui-preferences')) body = {profile_id: 'hearth', revision: null};
      else if (path.endsWith('/wallets')) body = {available: false, wallets: []};
      else if (path.endsWith('/payment-services')) body = {available: false, services: []};
      else if (path.endsWith('/models')) body = {models: ['chat'], default: 'chat'};
      else if (path === '/api/v1/teams/acme/threads') body = [{...thread, last_seq: 3}];
      else if (path === '/api/v1/threads/th1') body = {...thread, last_seq: 3};
      else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
      else if (path.endsWith('/providers')) body = [{id: 'builtin', display_name: 'Built-in', availability: {state: 'available'}}];
      else if (path.endsWith('/tasks')) body = [task];
      else if (path.endsWith('/specs')) body = specs;
      else if (path.endsWith('/review')) body = {source: {seq: 3, sha256: 'a'.repeat(64), payload: snapshot}, current_source_seq: 3, comments, truncated: false};
      else if (path.endsWith('/review/comments')) {
        const incoming = request.postDataJSON();
        expect(incoming.anchor).toEqual({snapshot_seq: 3, snapshot_sha256: 'a'.repeat(64), path: 'a.txt', side: 'after', line_start: 2, line_end: 2, quote: 'new'});
        expect(incoming.task_id).toBe(2);
        body = {...incoming, status: 'open', created_by: 'u1', at: 1, placement: 'placed'}; comments.push(body);
      } else if (path.endsWith('/review/context')) body = {text: 'Captured review context', comments, truncated: false};
      return route.fulfill({contentType: 'application/json', body: JSON.stringify(body)});
    });
    try {
      await page.goto(`${base}/threads/th1`);
      const composer = page.getByRole('textbox', {name: 'Message', exact: true});
      await expect(composer).toBeVisible();
      await composer.fill('Keep my draft');
      await expect(composer).toHaveValue('Keep my draft');
      const panel = page.getByRole('complementary', {name: 'Side panel', exact: true});
      if (!(await panel.isVisible())) {
        const desktopTrigger = page.getByRole('button', {name: 'Side panel', exact: true});
        if (await desktopTrigger.isVisible()) {
          await desktopTrigger.click();
        } else {
          await page.getByRole('button', {name: 'Session details', exact: true}).click();
          const details = page.getByRole('region', {name: 'Session details', exact: true});
          await details.getByRole('button', {name: /^Side panel(?: \(\d+\))?…$/}).click();
        }
      }
      await panel.getByRole('tab', {name: 'Files', exact: true}).click();
      await page.getByRole('button', {name: 'Review feedback', exact: true}).click();
      await page.getByRole('button', {name: 'Project specs', exact: true}).click();
      await expect(page.getByText('Only verified candidates publish.', {exact: true})).toBeVisible();
      expect(posts).toEqual([]);
      await page.getByRole('button', {name: 'Comment on after a.txt line 2', exact: true}).click();
      await page.getByRole('textbox', {name: 'Review comment', exact: true}).fill('Explain the new behavior');
      await page.getByRole('combobox', {name: 'Link existing task', exact: true}).selectOption('2');
      await page.getByRole('button', {name: 'Save comment', exact: true}).click();
      await expect(page.getByText('Comment saved. The agent has not been sent a message.', {exact: true})).toBeVisible();
      await page.getByRole('checkbox').check();
      await page.getByRole('button', {name: 'Add feedback to message', exact: true}).click();
      await page.screenshot({path: `${out}/${name}-review.png`, fullPage: true});
      await panel.getByRole('button', {name: 'Close the side panel', exact: true}).click();
      await expect(panel).not.toBeVisible();
      await expect(composer).toHaveValue('Keep my draft\n\nCaptured review context');
      expect(posts).toEqual(['/api/v1/threads/th1/review/comments', '/api/v1/threads/th1/review/context']);
      expect(errors).toEqual([]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), `${name} horizontal overflow`).toBeLessThanOrEqual(1);
      await page.screenshot({path: `${out}/${name}.png`, fullPage: true});
      results.push({layout: name, passed: true, posts, scope: 'built console, fixture APIs only'});
    } finally {await context.close();}
  }
  await writeFile(`${out}/results.json`, JSON.stringify(results, null, 2));
  console.log(`PASS ${results.length} built-console workbench scenarios; no live runtime qualification.`);
} finally {await browser.close();}
