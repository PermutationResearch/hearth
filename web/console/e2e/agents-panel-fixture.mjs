// UI-only check of the built agent panel; no real agents are started.
import { chromium, expect } from '@playwright/test';
import { thread, machine, me, events } from './harness-fixture-data.mjs';
const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5197';
const browser = await chromium.launch({executablePath: process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless:true});
try {
  const context = await browser.newContext({viewport:{width:Number(process.env.HEARTH_UI_WIDTH ?? 1440),height:900}});
  const page = await context.newPage();
  const children = [
    {...thread, id:'sub1', title:'Review the changes', parent_thread_id:'th1', state:'running'},
    {...thread, id:'sub2', title:'Approve the deployment', parent_thread_id:'th1', state:'waiting_approval'},
  ];
  const teammates = [{id:'m1', handle:'researcher', name:'Researcher', machine:'dev', brief:'', status:'working', current:{id:'sub1',title:'Review the changes',state:'running'}, waiting:0},
    {id:'m2', handle:'writer', name:'Writer', machine:'dev', brief:'', status:'idle', current:null, waiting:0}];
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
    else if (path === '/api/v1/teams/acme/threads' || path === '/api/v1/teams/acme/machines/dev/threads') body = [thread, ...children];
    else if (path === '/api/v1/teams/acme/teammates') body = teammates;
    else if (path === '/api/v1/threads/th1') body = thread;
    else if (path === '/api/v1/threads/sub1') body = children[0];
    else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
    else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{id:'builtin',display_name:'Built-in',availability:{state:'available'}}];
    return route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
  });
  await page.goto(`${base}/threads/th1?changes=agents`);
  const panel = page.getByRole('region', {name:'Agents and team'});
  await expect(panel.getByRole('link', {name:'Manage team'})).toHaveAttribute('href', '/teammates/acme');
  await expect(panel.getByRole('region', {name:'Needs attention agents'})).toContainText('Approve the deployment');
  await expect(panel.getByRole('region', {name:'Working agents'})).toContainText('Review the changes');
  await expect(panel.getByRole('region', {name:'Working agents'})).toContainText('Researcher');
  await expect(panel.getByRole('region', {name:'Idle agents'})).toContainText('Writer');
  await expect(panel.getByRole('link', {name:'Researcher', exact:true})).toHaveAttribute('href','/teammates/acme/researcher');
  if (process.env.HEARTH_UI_SCREENSHOT) await page.screenshot({path:process.env.HEARTH_UI_SCREENSHOT});
  await expect(panel.getByRole('link', {name:'Manage Researcher'})).toHaveAttribute('href','/teammates/acme/researcher');
  await expect(panel.getByRole('button', {name:'Refresh agents'})).toBeEnabled();
  const search = panel.getByRole('searchbox', {name:'Search agents'});
  await search.fill('writer');
  await expect(panel.getByText('Writer', {exact:true})).toBeVisible();
  await expect(panel.getByText('Researcher', {exact:true})).toHaveCount(0);
  await search.fill('no such agent');
  await expect(panel.getByText('No agents match your search.')).toBeVisible();
  await search.clear();
  await panel.getByRole('button', {name:'Compare Review the changes'}).click();
  await expect(page).toHaveURL(/compare=sub1/);
  console.log('PASS agent groups, search, team links and comparison');
  await context.close();
} finally { await browser.close(); }
