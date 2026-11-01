// Built-console progress check with fixture events; no real tools are run.
import { chromium, expect } from '@playwright/test';
import { thread as baseThread, machine, me } from './harness-fixture-data.mjs';
const thread = {...baseThread, state:'running', last_seq:4};
const events = [
  {seq:1,at_unix:1,actor_kind:'user',actor_user:'u1',kind:'user.message',payload:{text:'Run the checks'}},
  {seq:2,at_unix:2,actor_kind:'agent',actor_user:null,kind:'assistant.message',payload:{text:'Checking the project.',tool_calls:[{id:'call1',name:'bash',arguments:{command:'npm test'}}]}},
  {seq:3,at_unix:3,actor_kind:'system',actor_user:null,kind:'tool.started',payload:{call_id:'call1'}},
  {seq:4,at_unix:4,actor_kind:'agent',actor_user:null,kind:'todo.updated',payload:{source:'agent_report',phases:[{id:'phase',title:'Verify changes',tasks:[{id:'a',text:'Review the code',state:'done'},{id:'b',text:'Run the tests',state:'in_progress'},{id:'c',text:'Check the result',state:'pending'},{id:'d',text:'Old check',state:'dropped',reason:'Replaced'}]}]}},
];
const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5197';
const browser = await chromium.launch({executablePath: process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless:true});
try {
  const context = await browser.newContext({viewport:{width:Number(process.env.HEARTH_UI_WIDTH ?? 1440),height:900}});
  const page = await context.newPage();
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.fulfill({contentType:'text/event-stream',body:events.map(event => `event: event\ndata: ${JSON.stringify(event)}\n\n`).join('')});
    let body = [];
    if (path === '/api/v1/me') body = me;
    else if (path === '/api/v1/csrf') body = {csrf:'fixture'};
    else if (path === '/api/v1/me/notifications') body = {unread:0, items:[]};
    else if (path === '/api/v1/ui-profiles') body = {profiles:[]};
    else if (path === '/api/v1/me/ui-preferences') body = {profile_id:'hearth', revision:null};
    else if (path === '/api/v1/wallets') body = {available:false, wallets:[]};
    else if (path === '/api/v1/payment-services') body = {available:false, services:[]};
    else if (path === '/api/v1/models') body = {models:['chat'], default:'chat'};
    else if (path === '/api/v1/teams/acme/threads' || path === '/api/v1/teams/acme/machines/dev/threads') body = [thread];
    else if (path === '/api/v1/threads/th1') body = thread;
    else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
    else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{id:'builtin',display_name:'Built-in',availability:{state:'available'}}];
    return route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
  });
  await page.goto(`${base}/threads/th1?changes=tasks`);
  const taskBar = page.getByRole('progressbar',{name:'Agent-reported tasks done'});
  await expect(taskBar).toHaveAttribute('value','1');
  await expect(taskBar).toHaveAttribute('max','3');
  await expect(page.getByText('33% of tasks')).toBeVisible();
  if (Number(process.env.HEARTH_UI_WIDTH ?? 1440) < 1024) {
    if (process.env.HEARTH_UI_SCREENSHOT) await page.screenshot({path:process.env.HEARTH_UI_SCREENSHOT});
    await page.getByRole('button',{name:'Close the side panel'}).click();
  }
  const toolBar = page.getByRole('progressbar',{name:/running, completion not reported/});
  await expect(toolBar).toBeVisible();
  await expect(toolBar).not.toHaveAttribute('aria-valuenow');
  if (process.env.HEARTH_UI_SCREENSHOT && Number(process.env.HEARTH_UI_WIDTH ?? 1440) >= 1024) await page.screenshot({path:process.env.HEARTH_UI_SCREENSHOT});
  await page.emulateMedia({reducedMotion:'reduce'});
  await expect(toolBar.locator('span')).toHaveCSS('animation-name','none');
  console.log('PASS reported task progress, indeterminate tool activity, reduced motion');
  await context.close();
} finally { await browser.close(); }
