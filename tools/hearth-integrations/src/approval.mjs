import { createServer } from 'node:http';
import { createHash, generateKeyPairSync, createPrivateKey, createPublicKey, randomBytes, sign, verify, timingSafeEqual } from 'node:crypto';
import { execFile } from 'node:child_process';
import { mkdir, open, readFile, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { IntegrationError, fail } from './errors.mjs';

// A payment approval records one person's decision on one exact intent. It never
// moves money: a separate executor must redeem the receipt with redeemReceipt.
const FORMAT = 'hearth.payment-approval.v1';
const DEFAULT_TTL_SECONDS = 900;
const LOCK_WAIT_MS = 5000;
const nullable = type => ({ type: [type, 'null'] });

export const paymentApprovalTool = {
  name: 'request_payment_approval',
  description: 'Ask the person to approve or reject one exact payment on a Hearth page outside this chat. Returns only the decision. Approving moves no money and is not permission for you to pay: a separate executor redeems the receipt once. Never retry a rejected or expired request without asking the person first.',
  inputSchema: {
    type: 'object',
    properties: {
      amount: { type: 'string', pattern: '^(0|[1-9][0-9]{0,17})(\\.[0-9]{1,18})?$', description: 'Decimal amount, for example "0.05".' },
      asset: { type: 'string', pattern: '^[A-Za-z0-9._-]{1,20}$' },
      network: { type: 'string', pattern: '^[a-z0-9][a-z0-9-]{0,39}$', description: 'For example "solana-mainnet".' },
      recipient: { type: 'string', minLength: 1, maxLength: 200, description: 'Address or pool id that would receive the payment.' },
      recipient_label: { type: 'string', maxLength: 120 },
      memo: { type: 'string', maxLength: 200 },
      expires_in_seconds: { type: 'integer', minimum: 60, maximum: 3600, description: 'How long the person has to decide. Default 900.' },
    },
    required: ['amount', 'asset', 'network', 'recipient'],
    additionalProperties: false,
  },
  outputSchema: {
    type: 'object',
    properties: {
      status: { type: 'string', enum: ['approved', 'rejected', 'declined', 'cancelled', 'expired', 'unavailable'] },
      approval_id: { type: 'string' },
      expires_at: { type: 'string' },
      instruction: { type: 'string' },
    },
    required: ['status', 'approval_id', 'expires_at', 'instruction'],
    additionalProperties: false,
  },
};

export function canonical(value) {
  if (Array.isArray(value)) return `[${value.map(canonical).join(',')}]`;
  if (value && typeof value === 'object') return `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${canonical(value[key])}`).join(',')}}`;
  return JSON.stringify(value);
}
const sha256 = text => createHash('sha256').update(text).digest('hex');

function text(value, label, max) {
  if (typeof value !== 'string' || !value.trim() || value.length > max || /[\u0000-\u001f\u007f]/u.test(value)) fail('INPUT_INVALID', `${label} must be nonempty text, at most ${max} characters`);
}
const optional = (value, label, max) => { if (value === undefined) return null; text(value, label, max); return value; };

// The exact intent the person decides on. Everything shown on the page and signed in the receipt.
export function checkIntent(args) {
  if (!args || typeof args !== 'object' || Array.isArray(args)) fail('INPUT_INVALID', 'Payment intent must be an object');
  const known = ['amount', 'asset', 'network', 'recipient', 'recipient_label', 'memo', 'expires_in_seconds'];
  const unknown = Object.keys(args).find(key => !known.includes(key));
  if (unknown) fail('INPUT_INVALID', `Unknown payment field: ${unknown}`);
  if (typeof args.amount !== 'string' || !/^(0|[1-9][0-9]{0,17})(\.[0-9]{1,18})?$/u.test(args.amount) || !/[1-9]/u.test(args.amount)) fail('INPUT_INVALID', 'amount must be a positive decimal string such as "0.05"');
  if (typeof args.asset !== 'string' || !/^[A-Za-z0-9._-]{1,20}$/u.test(args.asset)) fail('INPUT_INVALID', 'asset must be a short symbol');
  if (typeof args.network !== 'string' || !/^[a-z0-9][a-z0-9-]{0,39}$/u.test(args.network)) fail('INPUT_INVALID', 'network must be a lowercase name such as solana-mainnet');
  text(args.recipient, 'recipient', 200);
  const ttl = args.expires_in_seconds ?? DEFAULT_TTL_SECONDS;
  if (!Number.isInteger(ttl) || ttl < 60 || ttl > 3600) fail('INPUT_INVALID', 'expires_in_seconds must be an integer from 60 to 3600');
  return {
    intent: { amount: args.amount, asset: args.asset, network: args.network, recipient: args.recipient, recipient_label: optional(args.recipient_label, 'recipient_label', 120), memo: optional(args.memo, 'memo', 200) },
    ttlSeconds: ttl,
  };
}

// Append-only journal: each line carries the SHA-256 of the line before it, so an
// edited or removed line breaks the chain. One writer at a time through a lock file.
export class ApprovalJournal {
  constructor(directory) {
    this.directory = directory;
    this.file = path.join(directory, 'approvals.jsonl');
    this.lock = path.join(directory, 'approvals.lock');
  }

  async keys() {
    await mkdir(this.directory, { recursive: true, mode: 0o700 });
    const privatePath = path.join(this.directory, 'receipt-key.pem');
    const publicPath = path.join(this.directory, 'receipt-key.pub.pem');
    try {
      return { privateKey: createPrivateKey(await readFile(privatePath)), publicKey: createPublicKey(await readFile(publicPath)) };
    } catch (error) {
      if (error.code !== 'ENOENT') throw error;
    }
    const pair = generateKeyPairSync('ed25519');
    try {
      await writeFile(privatePath, pair.privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600, flag: 'wx' });
      await writeFile(publicPath, pair.publicKey.export({ type: 'spki', format: 'pem' }), { mode: 0o644, flag: 'wx' });
    } catch (error) {
      // Another process created the key first; use theirs.
      if (error.code !== 'EEXIST') throw error;
      await new Promise(resolve => setTimeout(resolve, 50));
      return { privateKey: createPrivateKey(await readFile(privatePath)), publicKey: createPublicKey(await readFile(publicPath)) };
    }
    return pair;
  }

  async entries() {
    let body;
    try { body = await readFile(this.file, 'utf8'); } catch (error) { if (error.code === 'ENOENT') return []; throw error; }
    const lines = body.split('\n').filter(Boolean);
    let previous = 'genesis';
    return lines.map((line, index) => {
      let entry;
      try { entry = JSON.parse(line); } catch { fail('JOURNAL_TAMPERED', `Approval journal line ${index + 1} is not JSON`); }
      if (entry.seq !== index + 1 || entry.prev !== previous) fail('JOURNAL_TAMPERED', `Approval journal chain breaks at line ${index + 1}`);
      previous = sha256(line);
      return entry;
    });
  }

  // Runs work(entries, append) while holding the journal lock, so a check and the
  // entry it decides on commit together.
  async transaction(work) {
    await mkdir(this.directory, { recursive: true, mode: 0o700 });
    const started = Date.now();
    let handle;
    while (!handle) {
      try { handle = await open(this.lock, 'wx', 0o600); }
      catch (error) {
        if (error.code !== 'EEXIST') throw error;
        if (Date.now() - started > LOCK_WAIT_MS) fail('JOURNAL_BUSY', 'Approval journal is locked by another writer');
        await new Promise(resolve => setTimeout(resolve, 20));
      }
    }
    try {
      const entries = await this.entries();
      let previous = 'genesis';
      if (entries.length) previous = sha256((await readFile(this.file, 'utf8')).split('\n').filter(Boolean).at(-1));
      const appended = [];
      const append = fields => { appended.push(fields); };
      const result = await work(entries, append);
      if (appended.length) {
        const out = await open(this.file, 'a', 0o600);
        try {
          let seq = entries.length;
          let lines = '';
          for (const fields of appended) {
            const line = JSON.stringify({ seq: ++seq, prev: previous, at: new Date().toISOString(), ...fields });
            previous = sha256(line);
            lines += `${line}\n`;
          }
          await out.write(lines);
          await out.sync();
        } finally { await out.close(); }
      }
      return result;
    } finally {
      await handle.close();
      await rm(this.lock, { force: true });
    }
  }
}

const decisionOf = (entries, id) => entries.filter(entry => entry.approval_id === id && entry.kind !== 'requested').at(0);

// The executor's only way in: verify the signed receipt for this exact intent and
// mark it used in the same journal write. Refuses forged, changed, expired or used receipts.
export async function redeemReceipt(directory, approvalId, intentArgs, { now = new Date() } = {}) {
  const journal = new ApprovalJournal(directory);
  const { publicKey } = await journal.keys();
  const { intent } = checkIntent(intentArgs);
  return journal.transaction(async (entries, append) => {
    const approved = entries.find(entry => entry.approval_id === approvalId && entry.kind === 'approved');
    if (!approved) fail('NO_RECEIPT', 'No approved receipt for this approval id');
    const { receipt, signature } = approved;
    if (typeof signature !== 'string' || !receipt || !verify(null, Buffer.from(canonical(receipt)), publicKey, Buffer.from(signature, 'base64'))) fail('RECEIPT_INVALID', 'Receipt signature does not verify');
    if (receipt.format !== FORMAT || receipt.approval_id !== approvalId || receipt.decision !== 'approved') fail('RECEIPT_INVALID', 'Receipt is not an approval for this id');
    if (receipt.intent_hash !== sha256(canonical(intent)) || canonical(receipt.intent) !== canonical(intent)) fail('INTENT_MISMATCH', 'Receipt was approved for different payment details');
    if (now >= new Date(receipt.expires_at)) fail('RECEIPT_EXPIRED', 'Receipt has expired');
    if (entries.some(entry => entry.approval_id === approvalId && entry.kind === 'redeemed')) fail('RECEIPT_USED', 'Receipt was already redeemed');
    append({ kind: 'redeemed', approval_id: approvalId, intent_hash: receipt.intent_hash });
    return { approval_id: approvalId, intent_hash: receipt.intent_hash, intent: receipt.intent };
  });
}

const escapeHtml = value => String(value).replace(/[&<>"']/gu, character => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[character]);

function page(title, body) {
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${escapeHtml(title)}</title><style>
:root{--bg:#f6f5f2;--card:#fff;--ink:#1b1b1a;--muted:#6b6a66;--line:#e2e0db;--accent:#1b1b1a;--warn:#7a4b00}
@media (prefers-color-scheme:dark){:root{--bg:#141413;--card:#1e1e1c;--ink:#ecebe7;--muted:#9d9b95;--line:#33322f;--accent:#ecebe7;--warn:#e0b25c}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:16px/1.5 system-ui,-apple-system,sans-serif;display:grid;place-items:center;min-height:100vh;padding:16px}
main{background:var(--card);border:1px solid var(--line);border-radius:14px;max-width:520px;width:100%;padding:28px}
h1{font-size:20px;margin:0 0 4px}p{color:var(--muted);margin:0 0 20px}dl{display:grid;grid-template-columns:auto 1fr;gap:10px 16px;margin:0 0 24px}
dt{color:var(--muted)}dd{margin:0;word-break:break-all;font-variant-numeric:tabular-nums}.amount{font-size:28px;font-weight:600;margin:0 0 20px}
.note{font-size:14px;color:var(--warn);margin:0 0 20px}form{display:flex;gap:12px}button{flex:1;font:inherit;padding:12px;border-radius:10px;border:1px solid var(--line);background:transparent;color:var(--ink);cursor:pointer}
button.primary{background:var(--accent);color:var(--card);border-color:var(--accent)}
</style></head><body><main>${body}</main></body></html>`;
}

// Serves the approval pages on 127.0.0.1 only. Each request has a one-time token in
// its link; the journal stores only the token's hash and the link never reaches the model.
export class ApprovalDesk {
  constructor({ directory, ttlMs } = {}) {
    this.journal = new ApprovalJournal(directory);
    this.pending = new Map();
    this.ttlMs = ttlMs;
  }

  async start() {
    this.starting ??= (async () => {
      this.signing = await this.journal.keys();
      this.server = createServer((request, response) => { void this.handle(request, response); });
      await new Promise((resolve, reject) => { this.server.once('error', reject); this.server.listen(0, '127.0.0.1', resolve); });
      this.origin = `http://127.0.0.1:${this.server.address().port}`;
    })();
    return this.starting;
  }

  async open(intent, ttlSeconds) {
    await this.start();
    const id = randomBytes(16).toString('hex');
    const token = randomBytes(32).toString('base64url');
    const expiresAt = new Date(Date.now() + (this.ttlMs ?? ttlSeconds * 1000));
    const intentHash = sha256(canonical(intent));
    await this.journal.transaction((entries, append) => {
      append({ kind: 'requested', approval_id: id, intent, intent_hash: intentHash, expires_at: expiresAt.toISOString(), token_sha256: sha256(token) });
    });
    let settle;
    const decided = new Promise(resolve => { settle = resolve; });
    const entry = { id, intent, intentHash, tokenHash: sha256(token), expiresAt, settle, decided, open: true };
    entry.timer = setTimeout(() => { void this.close(id, 'expired'); }, expiresAt - Date.now());
    this.pending.set(id, entry);
    return { id, url: `${this.origin}/approve/${id}?t=${token}`, expiresAt, decided };
  }

  // Ends a request without a decision (expired, withdrawn, declined, cancelled).
  async close(id, kind) {
    const entry = this.pending.get(id);
    if (!entry?.open) return;
    entry.open = false;
    clearTimeout(entry.timer);
    await this.journal.transaction((entries, append) => { if (!decisionOf(entries, id)) append({ kind, approval_id: id }); });
    entry.settle(kind);
  }

  async decide(entry, decision) {
    entry.open = false;
    clearTimeout(entry.timer);
    const decidedAt = new Date();
    await this.journal.transaction((entries, append) => {
      if (decisionOf(entries, entry.id)) fail('ALREADY_DECIDED', 'This request already has a decision');
      if (decision === 'rejected') { append({ kind: 'rejected', approval_id: entry.id }); return; }
      const receipt = { format: FORMAT, approval_id: entry.id, intent_hash: entry.intentHash, intent: entry.intent, decision: 'approved', decided_at: decidedAt.toISOString(), expires_at: entry.expiresAt.toISOString() };
      append({ kind: 'approved', approval_id: entry.id, receipt, signature: sign(null, Buffer.from(canonical(receipt)), this.signing.privateKey).toString('base64') });
    });
    entry.settle(decision);
  }

  tokenMatches(entry, token) {
    if (typeof token !== 'string') return false;
    return timingSafeEqual(Buffer.from(sha256(token), 'hex'), Buffer.from(entry.tokenHash, 'hex'));
  }

  async handle(request, response) {
    const send = (code, title, body) => {
      response.writeHead(code, {
        'content-type': 'text/html; charset=utf-8',
        'cache-control': 'no-store',
        // no-referrer would make Chrome send Origin: null on the form post, which the origin check refuses.
        'referrer-policy': 'same-origin',
        'x-frame-options': 'DENY',
        'content-security-policy': "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'",
      });
      response.end(page(title, body));
    };
    try {
      // Refuse other Host names (DNS rebinding) and cross-site form posts.
      if (request.headers.host !== this.origin.slice('http://'.length)) return send(403, 'Refused', '<h1>Refused</h1><p>Wrong host.</p>');
      if (request.method === 'POST' && request.headers.origin !== undefined && request.headers.origin !== this.origin) return send(403, 'Refused', '<h1>Refused</h1><p>Cross-site request.</p>');
      const url = new URL(request.url, this.origin);
      const match = /^\/approve\/([0-9a-f]{32})$/u.exec(url.pathname);
      const entry = match && this.pending.get(match[1]);
      if (!entry) return send(404, 'Not found', '<h1>Not found</h1>');
      let token = url.searchParams.get('t');
      let decision;
      if (request.method === 'POST') {
        let body = '';
        for await (const chunk of request) { body += chunk; if (body.length > 4096) return send(413, 'Too large', '<h1>Too large</h1>'); }
        const form = new URLSearchParams(body);
        token = form.get('t');
        decision = form.get('decision');
      } else if (request.method !== 'GET') return send(405, 'Not allowed', '<h1>Not allowed</h1>');
      if (!this.tokenMatches(entry, token)) return send(403, 'Refused', '<h1>Refused</h1><p>This link is not valid.</p>');
      if (!entry.open) return send(409, 'Closed', '<h1>This request is closed</h1><p>It was already decided, withdrawn or expired. Nothing was approved here.</p>');
      const { intent } = entry;
      if (request.method === 'GET') {
        const rows = [['Asset', intent.asset], ['Network', intent.network], ['To', intent.recipient_label ? `${intent.recipient_label} (${intent.recipient})` : intent.recipient], ...(intent.memo ? [['Memo', intent.memo]] : []), ['Decide by', entry.expiresAt.toISOString().replace('T', ' ').slice(0, 16) + ' UTC']];
        return send(200, 'Approve payment', `<h1>Approve this payment?</h1><p>An agent asked to pay. Check every detail.</p>
<p class="amount">${escapeHtml(intent.amount)} ${escapeHtml(intent.asset)}</p>
<dl>${rows.map(([key, value]) => `<dt>${escapeHtml(key)}</dt><dd>${escapeHtml(value)}</dd>`).join('')}</dl>
<p class="note">Approving creates a one-time receipt for exactly these details. It does not send money by itself.</p>
<form method="post" action="/approve/${entry.id}"><input type="hidden" name="t" value="${escapeHtml(token)}">
<button type="submit" name="decision" value="reject">Reject</button><button class="primary" type="submit" name="decision" value="approve">Approve</button></form>`);
      }
      if (decision !== 'approve' && decision !== 'reject') return send(400, 'Bad request', '<h1>Choose Approve or Reject</h1>');
      await this.decide(entry, decision === 'approve' ? 'approved' : 'rejected');
      return send(200, decision === 'approve' ? 'Approved' : 'Rejected', decision === 'approve'
        ? '<h1>Approved</h1><p>A one-time receipt was recorded for exactly these details. No money has moved. You can close this tab.</p>'
        : '<h1>Rejected</h1><p>Nothing was approved. You can close this tab.</p>');
    } catch (error) {
      if (error instanceof IntegrationError && error.code === 'ALREADY_DECIDED') return send(409, 'Closed', '<h1>This request is closed</h1>');
      return send(500, 'Error', '<h1>Something went wrong</h1><p>Nothing was approved.</p>');
    }
  }

  async shutdown() {
    for (const id of this.pending.keys()) await this.close(id, 'withdrawn');
    if (this.server) await new Promise(resolve => this.server.close(resolve));
  }
}

// URL elicitation lets the client open the page itself. It arrived in 2025-11-25:
// Codex 0.163.0 advertises it on 2025-06-18 but declines every URL card unseen.
export function canOpenUrl(peer) {
  const elicitation = peer?.capabilities?.elicitation;
  return Boolean(elicitation && typeof elicitation === 'object' && elicitation.url !== undefined && peer.protocolVersion >= '2025-11-25');
}

// Without URL elicitation (Claude Code 2.1.220) the server opens the page in the
// person's browser itself, so the link still never passes through the model.
export function openInBrowser(url, opener = process.env.HEARTH_APPROVAL_OPENER ?? (process.platform === 'darwin' ? 'open' : 'xdg-open')) {
  return new Promise(resolve => {
    execFile(opener, [url], { timeout: 10000 }, error => resolve(!error));
  });
}

const INSTRUCTIONS = {
  approved: 'The person approved exactly these payment details. Nothing has been paid: a separate executor must redeem the receipt, once. Do not change the details, retry or pay by other means.',
  rejected: 'The person rejected this payment. Do not go ahead or ask again unless they bring it up.',
  declined: 'The approval page was not opened. Do not go ahead with the payment; ask the person in chat whether they still want it.',
  cancelled: 'The approval request was closed without a decision. Do not go ahead with the payment.',
  expired: 'No decision was made before the deadline. Do not go ahead; ask the person before requesting again.',
  unavailable: 'Hearth could not show the approval page to the person. Do not go ahead with the payment; tell them it needs their approval on the Hearth page.',
};

export async function requestPaymentApproval(args, { peer, signal, desk, opener } = {}) {
  const { intent, ttlSeconds } = checkIntent(args);
  if (signal?.aborted) fail('CANCELLED', 'Operation cancelled', { possiblyDispatched: false });
  const request = await desk.open(intent, ttlSeconds);
  const result = status => ({ status, approval_id: request.id, expires_at: request.expiresAt.toISOString(), instruction: INSTRUCTIONS[status] });
  const withdraw = () => { void desk.close(request.id, 'withdrawn'); };
  signal?.addEventListener('abort', withdraw, { once: true });
  try {
    const viaClient = canOpenUrl(peer);
    if (viaClient) {
      const to = intent.recipient_label ?? intent.recipient;
      let reply;
      try {
        reply = await peer.request('elicitation/create', { mode: 'url', elicitationId: request.id, url: request.url, message: `Approve or reject paying ${intent.amount} ${intent.asset} to ${to} on Hearth's approval page. Approving does not move money.` }, { signal });
      } catch (error) {
        if (error?.code !== 'CLIENT_REQUEST_FAILED') throw error;
        reply = { action: (await openInBrowser(request.url, opener)) ? 'accept' : 'unavailable' };
      }
      if (reply?.action !== 'accept') {
        const status = reply?.action === 'decline' ? 'declined' : reply?.action === 'cancel' ? 'cancelled' : 'unavailable';
        await desk.close(request.id, status);
        return result(status);
      }
    } else if (!await openInBrowser(request.url, opener)) {
      await desk.close(request.id, 'unavailable');
      return result('unavailable');
    }
    const status = await request.decided;
    if (signal?.aborted) fail('CANCELLED', 'Approval request withdrawn', { possiblyDispatched: false });
    if (viaClient) peer.notify('notifications/elicitation/complete', { elicitationId: request.id });
    return result(status);
  } finally {
    signal?.removeEventListener('abort', withdraw);
  }
}
