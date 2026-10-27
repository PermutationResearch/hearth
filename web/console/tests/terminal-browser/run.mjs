import { spawn } from 'node:child_process';
import { chromium } from '@playwright/test';
const server = spawn(process.execPath, ['node_modules/vite/bin/vite.js', '--host', '127.0.0.1', '--port', '4180', '--strictPort'], { stdio: ['ignore', 'ignore', 'inherit'] });
let browser;
try {
  const deadline = Date.now() + 15000;
  while (true) {
    if (server.exitCode !== null) throw new Error(`Vite exited ${server.exitCode}`);
    try { if ((await fetch('http://127.0.0.1:4180/tests/terminal-browser/')).ok) break; } catch {}
    if (Date.now() > deadline) throw new Error('Vite did not become ready');
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  browser = await chromium.launch({ headless: true, ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {}) });
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  page.on('pageerror', (err) => console.error(err));
  await page.goto('http://127.0.0.1:4180/tests/terminal-browser/');
  await page.waitForFunction(() => typeof window.runImageTest === 'function');
  const result = await page.evaluate(() => window.runImageTest());
  console.log(JSON.stringify({ browser: browser.version(), image: result }, null, 2));
  if (!result.stored || !result.canvases.some((c) => c.red > 0)) process.exitCode = 1;
} finally { await browser?.close(); server.kill('SIGTERM'); }
