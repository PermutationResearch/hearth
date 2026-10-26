import test from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import { spawn } from 'node:child_process';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { compileCandidate, approveArtifact, runArtifact, createServedHarness } from '../src/index.mjs';
import { planFor, provenance, mcpClient, cli, exec } from './helpers.mjs';

const executablePath = process.env.HEARTH_BROWSER_EXECUTABLE;
const browserTest = executablePath ? test : test.skip;
function escape(value) { return value.replace(/[&<>"']/gu, char => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[char]); }
async function fixture(t) {
  const foreignRequests = [];
  let postHits = 0;
  let slowResolve;
  let slowClosed = false;
  const slowStarted = new Promise(resolve => { slowResolve = resolve; });
  const foreign = http.createServer((req, res) => { foreignRequests.push({url:req.url,method:req.method,headers:req.headers}); res.end('foreign'); });
  await new Promise(resolve => foreign.listen(0, '127.0.0.1', resolve));
  const foreignOrigin = `http://127.0.0.1:${foreign.address().port}`;
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://local');
    if (req.method !== 'GET' && req.method !== 'HEAD') { postHits++; res.end('mutated'); return; }
    res.setHeader('content-type', 'text/html');
    if (url.pathname === '/redirect') { res.writeHead(302, { location: `${foreignOrigin}/leak` }); res.end(); return; }
    if (url.pathname === '/foreign') { res.end(`<img src="${foreignOrigin}/image"><p data-testid="result">public</p>`); return; }
    if (url.pathname === '/post') { res.end('<script>fetch("/mutate",{method:"POST",body:"write"})</script><p data-testid="result">public</p>'); return; }
    if (url.pathname === '/slow') {
      slowResolve();
      const timer = setTimeout(() => res.end('<p data-testid="result">slow</p>'), 15000);
      res.on('close', () => { clearTimeout(timer); slowClosed = true; }); return;
    }
    const query = escape(url.searchParams.get('q') ?? '');
    if (query === 'no-results' || query === 'hidden-empty') {
      res.end(`<p data-testid="empty-results" ${query === 'hidden-empty' ? 'hidden' : ''}>No results</p>`); return;
    }
    if (query === 'conflicting-empty') {
      res.end('<p data-testid="result">A row</p><p data-testid="empty-results">No results</p>'); return;
    }
    res.end(`<html><body><h1>Public fixture</h1><form action="/search" method="GET"><label>Query<input name="q" value="${query}"></label><button>Search</button></form><p data-testid="result">${query}: one</p><p data-testid="result">${query}: two</p></body></html>`);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(async () => {
    server.closeAllConnections(); foreign.closeAllConnections();
    await Promise.all([new Promise(resolve => server.close(resolve)), new Promise(resolve => foreign.close(resolve))]);
  });
  return { origin: `http://127.0.0.1:${server.address().port}`, foreignOrigin, foreignHits: () => foreignRequests.filter(request => !(request.method === 'HEAD' && request.url === '/' && request.headers.host?.startsWith('localhost:') && !request.headers['user-agent'])).length, foreignRequests, postHits: () => postHits, slowStarted, slowClosed: () => slowClosed };
}
async function temporary(t) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'hearth-browser-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  return root;
}
async function approved(root, plan) {
  const candidate = await compileCandidate(root, plan, provenance(plan.origins[0]));
  await approveArtifact(candidate.directory, candidate.digest, 'fixture operator');
  return candidate;
}

browserTest('browser startup keeps the plan budget when an action has a short deadline', async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const candidate = await approved(root, planFor(site.origin, '/slow'));
  await assert.rejects(runArtifact(candidate.directory, { query: 'short-action' }, { executablePath, timeout: 1 }), error => {
    assert.equal(error.code, 'BROWSER_ACTION_FAILED');
    assert.equal(error.details.actionIndex, 0);
    assert.equal(error.details.possiblyDispatched, true, 'the action deadline applies after browser startup');
    return true;
  });
});

browserTest('actual stdio mint inspection → GET form plan → explicit SHA approval → served MCP multiple inputs', async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const mint = mcpClient(['mint', '--root', root, '--origins', JSON.stringify([site.origin])]);
  t.after(() => mint.close());
  await mint.initialize();
  const opened = await mint.call('browser_open', { url: `${site.origin}/search` });
  assert.equal(opened.isError, undefined, JSON.stringify(opened));
  assert.match((await mint.call('browser_snapshot')).structuredContent.snapshot, /Public fixture/u);
  assert.equal((await mint.call('browser_fill', { selector: { role: 'textbox', name: 'Query' }, value: 'inspected' })).isError, undefined);
  assert.equal((await mint.call('browser_click', { selector: { role: 'button', name: 'Search' } })).isError, undefined);
  assert.match((await mint.call('browser_snapshot')).structuredContent.snapshot, /inspected: one/u);
  const plan = planFor(site.origin);
  plan.actions[0].url.query = {};
  plan.actions.splice(1, 0, { kind: 'fill', selector: { role: 'textbox', name: 'Query' }, value: { input: 'query' } }, { kind: 'click', selector: { role: 'button', name: 'Search' } });
  const invalid = structuredClone(plan); invalid.source = 'arbitrary model code';
  assert.equal((await mint.call('draft_check', { plan: invalid })).structuredContent.error.code, 'PLAN_INVALID');
  assert.equal((await mint.call('draft_check', { plan })).structuredContent.valid, true);
  const drafted = (await mint.call('draft_write', { plan, minter: 'existing coding agent through stdio MCP' })).structuredContent;
  t.diagnostic(`Minted candidate SHA: ${drafted.digest}`);
  await assert.rejects(createServedHarness(drafted.directory), { code: 'APPROVAL_REQUIRED' });
  const receipt = JSON.parse((await exec(process.execPath, [cli, 'approve', '--artifact', drafted.directory, '--sha', drafted.digest, '--operator', 'fixture human operator'])).stdout);
  assert.equal(receipt.digest, drafted.digest);
  await mint.call('browser_close');
  const mintExit = await mint.close();
  assert.equal(mintExit.code, 0);
  const served = mcpClient(['serve', '--artifact', drafted.directory]);
  t.after(() => served.close());
  await served.initialize();
  const list = (await served.request('tools/list').response).result.tools;
  assert.equal(list[0].name, plan.id);
  assert.deepEqual(list[0].inputSchema, plan.inputSchema);
  for (const query of ['apple', 'banana & punctuation $(not-code)']) {
    const output = await served.call(plan.id, { query });
    assert.equal(output.isError, undefined, JSON.stringify(output));
    assert.deepEqual(output.structuredContent, { rows: [`${query}: one`, `${query}: two`] });
  }
  assert.equal((await served.call(plan.id, { query: 'x', extra: 'no' })).structuredContent.error.code, 'INPUT_INVALID');
  await writeFile(path.join(drafted.directory, 'src/operation.ts'), '// edited after approval\n');
  assert.equal((await served.call(plan.id, { query: 'x' })).structuredContent.error.code, 'ARTIFACT_INVALID');
  assert.equal((await served.close()).code, 0);
});

browserTest('runtime blocks POST, unknown-origin assets and redirect follow requests before target dispatch', async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  for (const pathname of ['/post', '/foreign', '/redirect']) {
    const candidate = await approved(root, planFor(site.origin, pathname));
    await assert.rejects(runArtifact(candidate.directory, { query: 'x' }, { executablePath }), error => {
      assert.equal(error.code, 'NETWORK_DENIED');
      assert.equal(error.details.possiblyDispatched, true);
      const codes = error.details.violations.map(item => item.code);
      assert.ok(codes.includes(pathname === '/post' ? 'METHOD_DENIED' : pathname === '/foreign' ? 'ORIGIN_DENIED' : 'REDIRECT_DENIED'), JSON.stringify(error.details));
      return true;
    });
  }
  assert.equal(site.foreignHits(), 0, `Unapproved asset and redirect destination received no browser request: ${JSON.stringify(site.foreignRequests)}`);
  t.diagnostic(`Unrelated localhost HEAD health probes: ${site.foreignRequests.length}`);
  assert.equal(site.postHits(), 0, 'POST endpoint received no request');
});

browserTest('selector breakage produces structured diagnostics; MCP cancellation joins browser work and exits', async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const broken = planFor(site.origin); broken.actions[1].selector = { testId: 'missing-result' };
  const candidate = await approved(root, broken);
  await assert.rejects(runArtifact(candidate.directory, { query: 'x' }, { executablePath, timeout: 600 }), error => {
    assert.equal(error.code, 'BROWSER_ACTION_FAILED');
    assert.equal(error.details.actionIndex, 1);
    assert.equal(error.details.possiblyDispatched, true);
    assert.match(error.details.reason, /missing-result/u);
    return true;
  });
  const slow = await approved(root, planFor(site.origin, '/slow'));
  const client = mcpClient(['serve', '--artifact', slow.directory]);
  t.after(() => client.close());
  await client.initialize();
  const request = client.request('tools/call', { name: 'fixture_search', arguments: { query: 'cancel' } });
  await site.slowStarted;
  client.send({ method: 'notifications/cancelled', params: { requestId: request.id, reason: 'fixture cancellation' } });
  const result = (await request.response).result;
  assert.equal(result.isError, true);
  assert.equal(result.structuredContent.error.code, 'CANCELLED');
  assert.equal(result.structuredContent.error.details.possiblyDispatched, true);
  assert.equal((await client.close()).code, 0, 'EOF joined jobs and closed owned browser');
});

browserTest('mint cancellation joins inspection work and permits a fresh session', async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const client = mcpClient(['mint', '--root', root, '--origins', JSON.stringify([site.origin])]);
  t.after(() => client.close());
  await client.initialize();
  const request = client.request('tools/call', { name: 'browser_open', arguments: { url: `${site.origin}/slow` } });
  await site.slowStarted;
  client.send({ method: 'notifications/cancelled', params: { requestId: request.id, reason: 'cancel inspection' } });
  const result = (await request.response).result;
  assert.equal(result.structuredContent.error.code, 'CANCELLED');
  assert.equal((await client.call('browser_open', { url: `${site.origin}/search?q=fresh` })).isError, undefined);
  assert.match((await client.call('browser_snapshot')).structuredContent.snapshot, /fresh: one/u);
  assert.equal((await client.close()).code, 0);
});


browserTest('array extraction returns zero results only with inspected visible empty-state evidence', async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const plan = planFor(site.origin);
  plan.actions[1].emptySelector = { testId: 'empty-results' };
  const candidate = await approved(root, plan);
  assert.deepEqual(await runArtifact(candidate.directory, { query: 'no-results' }, { executablePath, timeout: 1500 }), { rows: [] });
  assert.deepEqual(await runArtifact(candidate.directory, { query: 'normal' }, { executablePath }), { rows: ['normal: one', 'normal: two'] });
  plan.outputSchema.properties.rows.minItems = 0;
  const explicitZero = await approved(root, plan);
  assert.deepEqual(await runArtifact(explicitZero.directory, { query: 'no-results' }, { executablePath }), { rows: [] });
});

browserTest('empty-result evidence preserves selector drift and contradictory-state diagnostics', async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const plan = planFor(site.origin);
  plan.actions[1].emptySelector = { testId: 'empty-results' };
  const candidate = await approved(root, plan);
  await assert.rejects(runArtifact(candidate.directory, { query: 'hidden-empty' }, { executablePath, timeout: 1500 }), { code: 'BROWSER_ACTION_FAILED' });
  await assert.rejects(runArtifact(candidate.directory, { query: 'conflicting-empty' }, { executablePath }), { code: 'EMPTY_STATE_CONFLICT' });
  plan.actions[1].selector = { testId: 'missing-result' };
  plan.actions[1].emptySelector = { testId: 'missing-empty-state' };
  const drifted = await approved(root, plan);
  await assert.rejects(runArtifact(drifted.directory, { query: 'normal' }, { executablePath, timeout: 1500 }), error => {
    assert.equal(error.code, 'BROWSER_ACTION_FAILED');
    assert.equal(error.details.actionIndex, 1);
    assert.equal(error.details.possiblyDispatched, true);
    assert.match(error.details.reason, /missing-result/u);
    return true;
  });
});

browserTest('dedicated call command runs the approved served MCP tool and refuses unapproved or changed sources', async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const plan = planFor(site.origin);
  const candidate = await compileCandidate(root, plan, provenance(site.origin));
  const call = query => new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [cli, 'call', '--artifact', candidate.directory, '--input', JSON.stringify({ query })], { stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', chunk => { stdout += chunk.toString('utf8'); });
    child.stderr.on('data', chunk => { stderr += chunk.toString('utf8'); });
    child.once('error', reject);
    child.once('close', code => {
      if (code === 0) resolve({ stdout, stderr });
      else reject(Object.assign(new Error(`call exited ${code}`), { stderr }));
    });
  });
  await assert.rejects(call('unapproved'), error => {
    assert.equal(JSON.parse(error.stderr).error.code, 'APPROVAL_REQUIRED');
    return true;
  });
  await approveArtifact(candidate.directory, candidate.digest, 'fixture operator');
  for (const query of ['first', 'second & $(literal)']) {
    assert.deepEqual(JSON.parse((await call(query)).stdout), { rows: [`${query}: one`, `${query}: two`] });
  }
  await writeFile(path.join(candidate.directory, 'src/operation.ts'), '// changed source\n');
  await assert.rejects(call('tampered'), error => {
    assert.equal(JSON.parse(error.stderr).error.code, 'ARTIFACT_INVALID');
    return true;
  });
});


browserTest('call cancellation joins its actual served MCP child and browser request before exit', { timeout: 15000 }, async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const candidate = await approved(root, planFor(site.origin, '/slow'));
  const child = spawn(process.execPath, [cli, 'call', '--artifact', candidate.directory, '--input', '{"query":"cancel"}'], { stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', chunk => { stderr += chunk.toString('utf8'); });
  child.stdout.resume();
  const ended = new Promise(resolve => child.once('close', (code, signal) => resolve({ code, signal })));
  t.after(async () => { if (child.exitCode === null) child.kill('SIGTERM'); await ended; });
  await site.slowStarted;
  const processList = (await exec('ps', ['-axo', 'pid=,ppid=,command='])).stdout;
  const server = processList.split('\n').map(line => line.match(/^\s*(\d+)\s+(\d+)\s+(.*)$/u))
    .find(match => match && Number(match[2]) === child.pid && match[3].includes('hearth-integrations.mjs serve --artifact'));
  assert.ok(server, 'call owns a real served MCP subprocess, rather than using the direct runtime');
  const serverPid = Number(server[1]);
  child.kill('SIGTERM');
  const exit = await ended;
  assert.equal(exit.code, 1);
  const error = JSON.parse(stderr).error;
  assert.equal(error.code, 'CANCELLED');
  assert.equal(error.details.possiblyDispatched, true);
  assert.equal(site.slowClosed(), true, 'owned browser request closed before caller exit');
  assert.throws(() => process.kill(serverPid, 0), { code: 'ESRCH' }, 'owned MCP child exited before caller returned');
  t.diagnostic(`Owned serve PID ${serverPid} joined after cancellation; browser request closed`);
});

browserTest('call deadline reports uncertain dispatch and joins the served browser work', { timeout: 15000 }, async t => {
  const site = await fixture(t);
  const root = await temporary(t);
  const candidate = await approved(root, planFor(site.origin, '/slow'));
  const { callArtifact } = await import('../src/index.mjs');
  await assert.rejects(callArtifact(candidate.directory, { query: 'deadline' }, { timeout: 3000 }), error => {
    assert.equal(error.code, 'TIMEOUT');
    assert.equal(error.details.possiblyDispatched, true);
    return true;
  });
  assert.equal(site.slowClosed(), true, 'deadline closes browser request before rejection completes');
});
