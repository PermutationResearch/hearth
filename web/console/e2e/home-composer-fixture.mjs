// Built-console home composer check; API responses are fixtures only.
import { chromium, expect } from '@playwright/test';
import { thread, machine, me } from './harness-fixture-data.mjs';
const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5197';
const browser = await chromium.launch({executablePath:process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless:true});
try {
  const context = await browser.newContext({viewport:{width:Number(process.env.HEARTH_UI_WIDTH ?? 1440),height:900},colorScheme:'light'});
  const page = await context.newPage();
  let submitted;
  await page.route('**/api/v1/**', async route => {
    const request = route.request(), path = new URL(request.url()).pathname;
    let body = [];
    if (path === '/api/v1/me') body = me;
    else if (path === '/api/v1/csrf') body = {csrf:'fixture'};
    else if (path === '/api/v1/me/notifications') body = {unread:0,items:[]};
    else if (path === '/api/v1/models') body = {models:['chat','small'],default:'chat'};
    else if (path === '/api/v1/teams/acme/machines') body = [machine,{...machine,id:'m2',name:'workspace'}];
    else if (path.endsWith('/providers')) body = [{id:'builtin',display_name:'Hearth',availability:{state:'available'}},{id:'codex',display_name:'Codex',availability:{state:'available'}},{id:'claude_agent',display_name:'Claude',availability:{state:'disabled',reason:'Not available'}}];
    else if (path === '/api/v1/teams/acme/machines/workspace/threads' && request.method() === 'POST') { submitted = request.postDataJSON(); body = {...thread,id:'new1'}; }
    else if (path === '/api/v1/threads/new1') body = {...thread,id:'new1'};
    else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
    else if (path === '/api/v1/teams/acme/audit') body = {rows:[]};
    return route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
  });
  await page.goto(`${base}/`);
  const task = page.getByRole('textbox',{name:'Task',exact:true});
  await expect(task).toBeVisible();
  const provider = page.getByRole('button',{name:'Provider: Hearth'});
  await expect(provider).toBeVisible();
  await page.getByRole('button',{name:'Machine: dev'}).click();
  const choices = page.getByRole('listbox',{name:'Machine'});
  await expect(choices.getByRole('option',{name:/^workspace\b/})).toBeVisible();
  expect(await choices.evaluate(el => getComputedStyle(el).backgroundColor)).not.toBe('rgb(255, 255, 255)');
  if (process.env.HEARTH_UI_SCREENSHOT) await page.screenshot({path:process.env.HEARTH_UI_SCREENSHOT});
  await choices.getByRole('option',{name:/^workspace\b/}).click();
  await expect(page.getByRole('button',{name:'Machine: workspace'})).toBeVisible();
  await page.getByRole('button',{name:'Provider: Hearth'}).click();
  const providers = page.getByRole('listbox',{name:'Provider'});
  await expect(providers.getByRole('option',{name:'Claude — Not available'})).toHaveAttribute('aria-disabled','true');
  await providers.getByRole('option',{name:'Codex'}).click();
  await expect(page.getByRole('button',{name:'Provider: Codex'})).toBeVisible();
  await expect(page.getByText('Run on', {exact:true})).toBeVisible();
  await expect(page.getByRole('button',{name:/^Mode:/})).toHaveCount(0);
  await expect(page.getByText('More options', {exact:true})).toHaveCount(0);
  await page.getByRole('button',{name:'Machine: workspace'}).focus();
  await page.keyboard.press('Space');
  await expect(page.getByRole('listbox',{name:'Machine'})).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('listbox',{name:'Machine'})).toHaveCount(0);
  await task.fill('Check the release');
  await page.getByRole('button',{name:'Start',exact:true}).click();
  await expect(page).toHaveURL(/threads\/new1/);
  expect(submitted).toMatchObject({message:'Check the release',mode:'ask',workdir:'~',provider:'codex'});
  console.log('PASS compact menus, disabled providers, keyboard and thread creation');
  await context.close();
} finally { await browser.close(); }
