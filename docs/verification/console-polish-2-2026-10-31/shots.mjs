// Screenshots of the Inbox, Papercuts, Skills and Notes pages against a built
// console with mocked API data. Run from web/console with `vite preview` on
// 5197; writes PNGs to SHOTS_OUT.
import { chromium, expect } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { me } from './e2e/harness-fixture-data.mjs';

const base = 'http://127.0.0.1:5197';
const out = process.env.SHOTS_OUT ?? '/tmp/shots3';
await mkdir(out, { recursive: true });
const now = Math.floor(Date.now() / 1000);
const day = 86400;
const limit = 'the model call failed: provider accepted the request but the response stream was invalid: provider stream error: {"code":"subscription_sharing_usage_limit_exceeded","message":"The ChatGPT user has reached their Subscription Sharing usage limit. Ask the user to try again after their usage limit resets or use an API key instead.","param":null,"type":"invalid_request_error"}';
const note = (over) => ({ thread: 'th1', teammate: null, routine: null, team: 'acme', routine_machine: null, read_at_unix: null, ...over });
const inbox = { unread: 3, items: [
  note({ id: 7, kind: 'team_note_proposal', title: 'A thread proposes a team note: trim-eval o01', body: "Add: The team's fiscal year starts on April 1.", created_at_unix: now - 3 * day }),
  note({ id: 6, kind: 'approval', title: '"trim-eval a04" has a question for you', body: "The notes app is static, and its README says no deploy target is configured. Where should I deploy it?", created_at_unix: now - 3 * day }),
  note({ id: 5, kind: 'approval', title: '"trim-eval a03" has a question for you', body: "I found `units` in `lab/sales/monthly_sales.csv`, but no recorded decision about its replacement. What exact name did the team agree on? You can enter it using Other.", created_at_unix: now - 3 * day, read_at_unix: now - day }),
  note({ id: 4, kind: 'failed', title: '"NUL output check (rerun)" failed', body: limit, created_at_unix: now - 8 * day, read_at_unix: now - day }),
  note({ id: 3, kind: 'done', title: '@reviewer finished "logs"', body: '', created_at_unix: now - 9 * day, read_at_unix: now - day }),
] };
const papercuts = [
  { id: 1, kind: 'bad_call', category: 'model', summary: 'the model sent tool arguments that are not JSON', occurrences: 14, reopened: 0, first_seen_unix: now - 9 * day, last_seen_unix: now - 3 * day, resolved_at_unix: null, resolved_by: null, resolution_note: null, last_detail: '{"_unparsed":""}', last_thread: 'th1' },
  { id: 2, kind: 'model_error', category: 'model', summary: 'a model call failed', occurrences: 4, reopened: 1, first_seen_unix: now - 12 * day, last_seen_unix: now - 8 * day, resolved_at_unix: null, resolved_by: null, resolution_note: null, last_detail: limit.replace('the model call failed: ', ''), last_thread: 'th1' },
];
const skill = (name, version, state, description) => ({ id: `${name}-${version}`, name, version, description, body: `# ${name}\n\n1. Read the request.\n2. Do the work.\n3. Check it.`, state, created_at_unix: now - 4 * day, created_by: 'arnaud', eval_run: state === 'published' ? 'run-1' : null, published_at_unix: null, published_by: null, retired_at_unix: null });
const skills = { index_cap: 4000, index_used: 640, index_omitted: 0, can_manage: true, skills: [
  skill('artifact-templates', 1, 'draft', 'Create or update reusable document, spreadsheet, presentation, image, or site templates from a supplied reference.'),
  skill('documents', 2, 'published', 'Create, edit, review, or redline Word documents and prepare content for Google Docs.'),
  skill('documents', 1, 'retired', 'Create or edit Word documents.'),
  skill('excel-live-control', 1, 'draft', "Inspect or edit the user's specifically identified open Excel workbook through a connected live-workbook integration."),
  skill('pdf', 1, 'draft', 'Read, create, edit, or fill PDF documents and inspect their rendered pages.'),
] };
const notes = { kind: 'team', cap: 2200, used: 0, notes: [], proposals: [
  { id: 5, op: 'add', text: "The team's fiscal year starts on April 1.", target: null, thread: { id: 'th1', title: 'trim-eval o01' }, seq: 3, proposed_at_unix: now - 3 * day },
] };
const browser = await chromium.launch({ executablePath: process.env.HEARTH_CHROME, headless: true });
try {
  for (const [name, width, height, scheme] of [['desktop-dark', 1440, 900, 'dark'], ['phone-light', 390, 844, 'light']]) {
    const context = await browser.newContext({ viewport: { width, height }, colorScheme: scheme });
    const page = await context.newPage();
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/api/v1/**', async route => {
      const path = new URL(route.request().url()).pathname;
      const body = path === '/api/v1/me' ? me
        : path === '/api/v1/csrf' ? { csrf: 'shots' }
        : path === '/api/v1/me/notifications' ? inbox
        : path === '/api/v1/teams/acme/papercuts' ? papercuts
        : path === '/api/v1/teams/acme/skills' ? skills
        : path === '/api/v1/teams/acme/notes' ? notes
        : [];
      return route.fulfill({ contentType: 'application/json', body: JSON.stringify(body) });
    });
    for (const [page_, path, ready] of [['inbox', '/inbox', 'trim-eval a04'], ['papercuts', '/papercuts/acme', 'a model call failed'], ['skills', '/skills/acme', 'excel-live-control'], ['notes', '/notes/acme', 'Proposed by agents']]) {
      await page.goto(`${base}${path}`);
      await expect(page.getByText(ready).first()).toBeVisible();
      await page.screenshot({ path: `${out}/${page_}-${name}.png`, fullPage: true });
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
      console.log(`${page_} ${name}: sideways overflow ${overflow}px`);
    }
    // The skills page with a row's menu open, then with the New skill panel open.
    await page.goto(`${base}/skills/acme`);
    await page.getByRole('button', { name: 'More actions for documents version 2' }).click();
    await expect(page.getByRole('menuitem', { name: 'Retire documents version 2' })).toBeVisible();
    await page.screenshot({ path: `${out}/skills-menu-${name}.png` });
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: 'New skill' }).first().click();
    await expect(page.getByRole('heading', { name: 'New skill' })).toBeVisible();
    await page.screenshot({ path: `${out}/skills-new-${name}.png`, fullPage: true });
    console.log(`${name}: page errors ${JSON.stringify(errors)}`);
    await context.close();
  }
} finally { await browser.close(); }
