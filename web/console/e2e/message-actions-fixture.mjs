// A built-console check with mocked API data, including a long response.
import { chromium, expect } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { thread, machine, me } from './harness-fixture-data.mjs';
const base = process.env.HEARTH_UI_SMOKE_URL ?? 'http://127.0.0.1:5197';
if (process.env.HEARTH_UI_SMOKE_OUT) await mkdir(process.env.HEARTH_UI_SMOKE_OUT, {recursive:true});
const browser = await chromium.launch({ executablePath: process.env.HEARTH_CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', headless: true, args: ['--no-sandbox'] });
try {
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'light' });
  const page = await context.newPage();
  const events = [
    { seq: 1, at_unix: 1, actor_kind: 'user', actor_user: 'u1', kind: 'user.message', payload: { text: 'A prompt to revisit' } },
    { seq: 2, at_unix: 2, actor_kind: 'agent', actor_user: null, kind: 'assistant.message', payload: { text: Array.from({length: 70}, (_, i) => `Paragraph ${i}: this is a longer answer to inspect.`).join('\n\n') } },
  ];
  await page.route('**/api/v1/**', async route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/events')) return route.fulfill({ contentType: 'text/event-stream', body: events.map(e => `event: event\ndata: ${JSON.stringify(e)}\n\n`).join('') });
    let body = [];
    if (path === '/api/v1/me') body = me;
    else if (path === '/api/v1/csrf') body = {csrf: 'fixture'};
    else if (path === '/api/v1/me/notifications') body = {unread: 0, items: []};
    else if (path === '/api/v1/ui-profiles') body = {profiles: []};
    else if (path === '/api/v1/me/ui-preferences') body = {profile_id: 'hearth', revision: null};
    else if (path === '/api/v1/wallets') body = {available: false, wallets: []};
    else if (path === '/api/v1/payment-services') body = {available: false, services: []};
    else if (path === '/api/v1/models') body = {models: ['chat'], default: 'chat'};
    else if (path === '/api/v1/teams/acme/threads') body = [thread];
    else if (path === '/api/v1/threads/th1') body = thread;
    else if (path === '/api/v1/teams/acme/machines/dev') body = machine;
    else if (path === '/api/v1/teams/acme/machines/dev/providers') body = [{id:'builtin',display_name:'Built-in',availability:{state:'available'}}];
    return route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
  });
  await page.goto(`${base}/chat/th1`);
  await expect(page.getByRole('tab', {name:'Tasks', selected:true})).toBeVisible();
  await expect(page.getByRole('heading', {name:'Task graph'})).toBeVisible();
  await expect(page.locator('.sidebar')).toBeVisible();
  await expect(page.locator('.agent-identity').first()).toContainText('Hearth');
  const prompt = page.locator('.j-user').first();
  await expect(prompt).toContainText('A prompt to revisit');
  await prompt.hover();
  await expect(prompt.getByRole('button', {name:'Copy this message'})).toBeVisible();
  await expect(prompt.getByRole('button', {name:'Revert'})).toBeVisible();
  await expect.poll(() => prompt.locator('.j-actions').evaluate(el => getComputedStyle(el).opacity)).toBe('1');
  const promptBox = await prompt.boundingBox();
  const promptText = await prompt.evaluate(el => {
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) if (walker.currentNode.textContent.includes('A prompt to revisit')) {
      const range = document.createRange(); range.selectNodeContents(walker.currentNode);
      const rect = range.getBoundingClientRect(); return {bottom: rect.bottom};
    }
    throw new Error('Prompt text not found');
  });
  const promptActions = await prompt.locator('.j-actions').boundingBox();
  expect(promptActions.y).toBeGreaterThanOrEqual(promptText.bottom);
  expect(Math.abs(promptActions.x - promptBox.x)).toBeLessThan(2);
  if (process.env.HEARTH_UI_SMOKE_OUT) await page.screenshot({path:`${process.env.HEARTH_UI_SMOKE_OUT}/prompt-actions.png`});
  await page.mouse.move(10, 10);
  await prompt.getByRole('button', {name:'Copy this message'}).focus();
  await expect.poll(() => prompt.locator('.j-actions').evaluate(el => getComputedStyle(el).opacity)).toBe('1');
  const reply = page.locator('.j-agent').first();
  await expect(reply).toContainText('Paragraph 69');
  const lastParagraph = reply.locator('p').last();
  const copy = reply.getByRole('button', {name:'Copy this reply'});
  const scrollEnd = page.getByRole('button', {name:'Scroll to end'});
  await scrollEnd.click();
  await expect(scrollEnd).toHaveCount(0);
  await expect.poll(() => page.locator('.timeline').evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(1);
  await lastParagraph.hover();
  await expect(copy).toBeInViewport();
  await expect(copy).toBeVisible();
  await expect.poll(() => reply.locator('.j-actions').evaluate(el => getComputedStyle(el).opacity)).toBe('1');
  const paragraphBox = await lastParagraph.boundingBox();
  const replyActions = await reply.locator('.j-actions').boundingBox();
  expect(replyActions.y).toBeGreaterThanOrEqual(paragraphBox.y + paragraphBox.height);
  expect(Math.abs(replyActions.x - paragraphBox.x)).toBeLessThan(2);
  const palette = await page.evaluate(() => getComputedStyle(document.body).getPropertyValue('--bg').trim());
  expect(palette).toBe('#10141a');
  const [accent, foreground] = await page.evaluate(() => {
    const style = getComputedStyle(document.body);
    return ['--accent', '--on-accent'].map(name => style.getPropertyValue(name).trim());
  });
  expect(accent).toBe('#8b7cf6');
  const luminance = color => color.match(/[0-9a-f]{2}/gi).map(hex => parseInt(hex, 16) / 255)
    .map(value => value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4)
    .reduce((sum, value, i) => sum + value * [0.2126, 0.7152, 0.0722][i], 0);
  const light = Math.max(luminance(accent), luminance(foreground));
  const dark = Math.min(luminance(accent), luminance(foreground));
  expect((light + 0.05) / (dark + 0.05), 'text contrast on accent').toBeGreaterThanOrEqual(4.5);
  if (process.env.HEARTH_UI_SMOKE_OUT) await page.screenshot({path:`${process.env.HEARTH_UI_SMOKE_OUT}/message-actions.png`});
  await page.getByRole('button', {name:'Appearance', exact:true}).click();
  await page.getByRole('combobox', {name:'Interface', exact:true}).selectOption('claude-style');
  expect(await page.locator('.harness-chat').evaluate(el => getComputedStyle(el).getPropertyValue('--bg').trim())).toBe('#f7f5ee');
  console.log('PASS bottom message actions, keyboard focus, graphite and paper palettes');
  await context.close();
} finally { await browser.close(); }
