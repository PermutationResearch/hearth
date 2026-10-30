import test from 'node:test';
import assert from 'node:assert/strict';
import http from 'node:http';
import { chmod, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { mcpClient } from './helpers.mjs';
import { ApprovalDesk, ApprovalJournal, redeemReceipt, requestPaymentApproval } from '../src/index.mjs';

// Never open the real browser from tests; cases that need the link pass their own opener.
process.env.HEARTH_APPROVAL_OPENER = '/usr/bin/true';

const intent = { amount: '0.05', asset: 'SOL', network: 'solana-mainnet', recipient: 'MUUSDCpool1111', recipient_label: 'MU / USDC' };
const until = async (check, what) => {
  for (let tries = 0; tries < 300; tries += 1) { const value = await check(); if (value) return value; await new Promise(resolve => setTimeout(resolve, 10)); }
  assert.fail(`timed out waiting for ${what}`);
};
async function stateDir(t) {
  const directory = await mkdtemp(path.join(tmpdir(), 'hearth-approval-'));
  t.after(() => rm(directory, { recursive: true, force: true }));
  return directory;
}
// The person's side: read the page, then press a button.
async function decide(link, decision, headers = {}) {
  const url = new URL(link);
  const form = new URLSearchParams({ t: url.searchParams.get('t'), decision }).toString();
  return send(new URL(url.pathname, url.origin), { method: 'POST', body: form, headers: { 'content-type': 'application/x-www-form-urlencoded', ...headers } });
}
function send(url, { method = 'GET', body, headers = {} } = {}) {
  return new Promise((resolve, reject) => {
    const request = http.request(url, { method, headers }, response => {
      let text = '';
      response.on('data', chunk => { text += chunk; });
      response.on('end', () => resolve({ status: response.statusCode, text, headers: response.headers }));
    });
    request.on('error', reject);
    request.end(body);
  });
}
async function urlClient(t, directory, action = 'accept') {
  const client = mcpClient(['ask', '--state', directory], {}, { onRequest: () => ({ result: { action } }) });
  t.after(() => client.close());
  await client.initialize({ elicitation: { form: {}, url: {} } }, '2025-11-25');
  return client;
}
async function openerFor(directory) {
  const opened = path.join(directory, 'opened-url');
  const opener = path.join(directory, 'opener.sh');
  await writeFile(opener, `#!/bin/sh\nprintf '%s' "$1" > '${opened}'\n`);
  await chmod(opener, 0o755);
  return { opener, link: () => until(() => readFile(opened, 'utf8').catch(() => ''), 'the browser open') };
}

test('a URL-capable client opens the page; the model gets only the decision and a receipt is journalled', async t => {
  const directory = await stateDir(t);
  const client = await urlClient(t, directory);
  const call = client.request('tools/call', { name: 'request_payment_approval', arguments: intent });
  const card = (await until(() => client.serverRequests[0], 'the URL card')).params;
  assert.equal(card.mode, 'url');
  assert.match(card.url, /^http:\/\/127\.0\.0\.1:\d+\/approve\/[0-9a-f]{32}\?t=/u);
  const pageView = await send(card.url);
  assert.equal(pageView.status, 200);
  // Under no-referrer Chrome posts the form with Origin: null and the page refuses its own button.
  assert.equal(pageView.headers['referrer-policy'], 'same-origin');
  assert.match(pageView.text, /0\.05 SOL/u);
  assert.match(pageView.text, /MU \/ USDC \(MUUSDCpool1111\)/u);
  assert.equal((await decide(card.url, 'approve', { origin: new URL(card.url).origin })).status, 200, 'a browser post carries the page origin');
  const result = (await call.response).result;
  assert.equal(result.structuredContent.status, 'approved');
  assert.equal(result.structuredContent.approval_id, card.elicitationId);
  const token = new URL(card.url).searchParams.get('t');
  assert.doesNotMatch(JSON.stringify(result), new RegExp(`127\\.0\\.0\\.1|${token}`, 'u'), 'the link never reaches the model');
  await until(() => client.notifications.find(note => note.method === 'notifications/elicitation/complete'), 'the completion notice');
  const kinds = (await new ApprovalJournal(directory).entries()).map(entry => entry.kind);
  assert.deepEqual(kinds, ['requested', 'approved']);
  assert.doesNotMatch(await readFile(path.join(directory, 'approvals.jsonl'), 'utf8'), new RegExp(token, 'u'), 'the journal keeps only the token hash');
});

test('a receipt redeems once, only for the exact intent, and never after it expires', async t => {
  const directory = await stateDir(t);
  const client = await urlClient(t, directory);
  const call = client.request('tools/call', { name: 'request_payment_approval', arguments: intent });
  const card = (await until(() => client.serverRequests[0], 'the URL card')).params;
  await decide(card.url, 'approve');
  const { approval_id: id, expires_at: expiresAt } = (await call.response).result.structuredContent;
  await assert.rejects(redeemReceipt(directory, id, { ...intent, amount: '0.5' }), { code: 'INTENT_MISMATCH' });
  await assert.rejects(redeemReceipt(directory, id, intent, { now: new Date(expiresAt) }), { code: 'RECEIPT_EXPIRED' });
  const redeemed = await redeemReceipt(directory, id, intent);
  assert.equal(redeemed.approval_id, id);
  await assert.rejects(redeemReceipt(directory, id, intent), { code: 'RECEIPT_USED' });
  const kinds = (await new ApprovalJournal(directory).entries()).map(entry => entry.kind);
  assert.deepEqual(kinds, ['requested', 'approved', 'redeemed'], 'refused redemptions write nothing; the one redemption is its own audit line');
});

test('a forged or edited receipt is refused', async t => {
  const directory = await stateDir(t);
  const client = await urlClient(t, directory);
  const call = client.request('tools/call', { name: 'request_payment_approval', arguments: intent });
  await decide((await until(() => client.serverRequests[0], 'the URL card')).params.url, 'approve');
  const id = (await call.response).result.structuredContent.approval_id;
  const file = path.join(directory, 'approvals.jsonl');
  const original = await readFile(file, 'utf8');
  // Editing a line in place breaks the hash chain.
  await writeFile(file, original.replace('"amount":"0.05"', '"amount":"5.00"'));
  await assert.rejects(redeemReceipt(directory, id, { ...intent, amount: '5.00' }), { code: 'JOURNAL_TAMPERED' });
  // A whole forged approval appended with a valid chain still lacks Hearth's signature.
  const lines = original.trimEnd().split('\n');
  const approved = JSON.parse(lines[1]);
  approved.receipt.intent.amount = '5.00';
  approved.receipt.intent_hash = 'f'.repeat(64);
  const { createHash } = await import('node:crypto');
  const forged = { ...approved, seq: 2, prev: createHash('sha256').update(lines[0]).digest('hex') };
  await writeFile(file, `${lines[0]}\n${JSON.stringify(forged)}\n`);
  await assert.rejects(redeemReceipt(directory, id, { ...intent, amount: '5.00' }), { code: 'RECEIPT_INVALID' });
});

test('a rejection leaves nothing to redeem', async t => {
  const directory = await stateDir(t);
  const client = await urlClient(t, directory);
  const call = client.request('tools/call', { name: 'request_payment_approval', arguments: intent });
  await decide((await until(() => client.serverRequests[0], 'the URL card')).params.url, 'reject');
  const result = (await call.response).result.structuredContent;
  assert.equal(result.status, 'rejected');
  await assert.rejects(redeemReceipt(directory, result.approval_id, intent), { code: 'NO_RECEIPT' });
});

test('the page refuses wrong tokens, other hosts, cross-site posts and a second decision', async t => {
  const directory = await stateDir(t);
  const client = await urlClient(t, directory);
  const call = client.request('tools/call', { name: 'request_payment_approval', arguments: intent });
  const link = (await until(() => client.serverRequests[0], 'the URL card')).params.url;
  const url = new URL(link);
  assert.equal((await send(new URL(`${url.pathname}?t=wrong`, url.origin))).status, 403);
  assert.equal((await send(link, { headers: { host: 'attacker.example' } })).status, 403);
  assert.equal((await decide(link, 'approve', { origin: 'https://attacker.example' })).status, 403);
  assert.equal((await decide(link, 'approve')).status, 200);
  assert.equal((await decide(link, 'reject')).status, 409);
  assert.equal((await call.response).result.structuredContent.status, 'approved');
});

test('a client without URL support gets the page opened in the browser, not shown to the model', async t => {
  // Claude Code 2.1.220: 2025-11-25, form cards only. Codex 0.163.0: URL cards advertised on 2025-06-18.
  for (const [capabilities, version] of [[{ elicitation: {} }, '2025-11-25'], [{ elicitation: { form: {}, url: {} } }, '2025-06-18']]) {
    const directory = await stateDir(t);
    const { opener, link } = await openerFor(directory);
    const client = mcpClient(['ask', '--state', directory], { HEARTH_APPROVAL_OPENER: opener });
    t.after(() => client.close());
    await client.initialize(capabilities, version);
    const call = client.request('tools/call', { name: 'request_payment_approval', arguments: intent });
    await decide(await link(), 'approve');
    assert.equal((await call.response).result.structuredContent.status, 'approved', version);
    assert.equal(client.serverRequests.length, 0, `no card was sent on ${version}`);
  }
});

test('declining to open the page closes the request', async t => {
  const directory = await stateDir(t);
  const client = await urlClient(t, directory, 'decline');
  const result = await client.call('request_payment_approval', intent);
  assert.equal(result.structuredContent.status, 'declined');
  assert.deepEqual((await new ApprovalJournal(directory).entries()).map(entry => entry.kind), ['requested', 'declined']);
});

test('cancelling the tool call withdraws the request and closes the page', async t => {
  const directory = await stateDir(t);
  const client = await urlClient(t, directory);
  const call = client.request('tools/call', { name: 'request_payment_approval', arguments: intent });
  const link = (await until(() => client.serverRequests[0], 'the URL card')).params.url;
  client.send({ method: 'notifications/cancelled', params: { requestId: call.id, reason: 'person moved on' } });
  assert.equal((await call.response).result.structuredContent.error.code, 'CANCELLED');
  await until(async () => (await new ApprovalJournal(directory).entries()).some(entry => entry.kind === 'withdrawn'), 'the withdrawal');
  assert.equal((await send(link)).status, 409, 'a withdrawn request no longer shows Approve');
  assert.equal((await decide(link, 'approve')).status, 409, 'a withdrawn request cannot be approved');
  assert.equal((await client.close()).code, 0);
});

test('an undecided request expires and cannot be approved afterwards', async t => {
  const directory = await stateDir(t);
  const desk = new ApprovalDesk({ directory, ttlMs: 50 });
  t.after(() => desk.shutdown());
  let link;
  const peer = { protocolVersion: '2025-11-25', capabilities: { elicitation: { url: {} } }, request: async (method, params) => { link = params.url; return { action: 'accept' }; }, notify() {} };
  const result = await requestPaymentApproval(intent, { peer, desk });
  assert.equal(result.status, 'expired');
  assert.equal((await decide(link, 'approve')).status, 409);
  await assert.rejects(redeemReceipt(directory, result.approval_id, intent), { code: 'NO_RECEIPT' });
});

test('bad payment details are refused before any page exists', async t => {
  const directory = await stateDir(t);
  const client = await urlClient(t, directory);
  for (const amount of ['0', '0.000', '-1', '1e3', '.5']) {
    const result = await client.call('request_payment_approval', { ...intent, amount });
    assert.equal(result.structuredContent.error.code, 'INPUT_INVALID', amount);
  }
  assert.equal(client.serverRequests.length, 0);
});
