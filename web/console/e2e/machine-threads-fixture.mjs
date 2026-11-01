// Built-console UI check; all machine and thread responses are fixtures.
import { chromium, expect } from '@playwright/test';
import { thread, machine, me } from './harness-fixture-data.mjs';
const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5197';
const browser = await chromium.launch({executablePath:process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',headless:true});
try {
  const context = await browser.newContext({viewport:{width:Number(process.env.HEARTH_UI_WIDTH ?? 1440),height:900}});
  const page = await context.newPage();
  const threads = [
    {...thread,id:'one',title:'Investigate the build',state:'running',updated_at_unix:1700000001},
    {...thread,id:'two',title:'Review deployment',state:'waiting_approval',updated_at_unix:1700000002},
    {...thread,id:'three',title:'Write release notes',state:'idle',teammate_handle:'writer',updated_at_unix:1700000003},
    {...thread,id:'four',title:'Old job',state:'failed',updated_at_unix:1700000004},
  ];
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    let body = [];
    if (path === '/api/v1/me') body = me;
    else if (path === '/api/v1/csrf') body = {csrf:'fixture'};
    else if (path === '/api/v1/me/notifications') body = {unread:0,items:[]};
    else if (path === '/api/v1/models') body = {models:['chat'],default:'chat'};
    else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
    else if (path === '/api/v1/teams/acme/threads' || path === '/api/v1/teams/acme/machines/dev/threads') body = threads;
    else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{id:'builtin',display_name:'Built-in',availability:{state:'available'}}];
    return route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
  });
  await page.goto(`${base}/machines/acme/dev/threads`);
  const list = page.getByRole('list',{name:'Threads'});
  await expect(list.getByRole('link',{name:'Investigate the build',exact:true})).toHaveAttribute('href','/threads/one');
  await expect(list.getByRole('link',{name:'Review deployment',exact:true})).toBeVisible();
  if (process.env.HEARTH_UI_SCREENSHOT) await page.screenshot({path:process.env.HEARTH_UI_SCREENSHOT});
  const filters = page.getByRole('group',{name:'Filter threads by status'});
  await filters.getByRole('button',{name:/Needs attention/}).click();
  await expect(list.getByRole('link',{name:'Review deployment',exact:true})).toBeVisible();
  await expect(list.getByRole('link',{name:'Investigate the build',exact:true})).toHaveCount(0);
  await filters.getByRole('button',{name:/All/}).click();
  const search = page.getByRole('searchbox',{name:'Search threads'});
  await search.fill('writer');
  await expect(list.getByRole('link',{name:'Write release notes',exact:true})).toBeVisible();
  await expect(list.getByRole('link',{name:'Review deployment',exact:true})).toHaveCount(0);
  await search.fill('no matching thread');
  await expect(page.getByText('No threads match these filters.')).toBeVisible();
  await page.getByRole('button',{name:'New thread'}).click();
  const task = page.getByRole('textbox',{name:'Task',exact:true});
  await task.fill('Keep this draft');
  await page.getByRole('button',{name:'Close',exact:true}).click();
  await page.getByRole('button',{name:'New thread'}).click();
  await expect(task).toHaveValue('Keep this draft');
  expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(1);
  console.log('PASS thread filters, search, creation draft and responsive layout');
  await context.close();
} finally { await browser.close(); }
