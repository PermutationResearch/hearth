import { createInterface } from 'node:readline';
import { BrowserSession } from './browser.mjs';
import { checkPlan, checkOrigins, keys, checkSelector } from './guardian.mjs';
import { compileCandidate, approvedArtifact, runArtifact } from './artifact.mjs';
import { IntegrationError, fail, diagnostic, cancelled } from './errors.mjs';

const schema = properties => ({ type: 'object', properties, required: Object.keys(properties), additionalProperties: false });
const selectorSchema = { oneOf: [schema({ testId: { type: 'string', minLength: 1, maxLength: 160 } }), schema({ role: { type: 'string' }, name: { type: 'string', minLength: 1, maxLength: 160 } })] };
const anyPlan = { type: 'object', description: 'Strict hearth.integration.v1 declarative plan. Use draft_check diagnostics; unknown code/fields/actions are refused.' };
export function createMintHarness({ root, origins, executablePath }) {
  checkOrigins(origins);
  let session;
  let busy = false;
  let closing = Promise.resolve();
  const tools = [
    { name: 'browser_open', description: 'Open a public read-only page at an operator-approved origin. No redirects or authentication.', inputSchema: schema({ url: { type: 'string', maxLength: 2048 } }) },
    { name: 'browser_snapshot', description: 'Bounded accessible snapshot of the current page. No evaluate or arbitrary JavaScript.', inputSchema: schema({}) },
    { name: 'browser_fill', description: 'Fill one stable selector; browser network remains restricted to approved origins and GET/HEAD.', inputSchema: schema({ selector: selectorSchema, value: { type: 'string', maxLength: 1024 } }) },
    { name: 'browser_click', description: 'Click one stable selector. Unsupported network requests are blocked and reported.', inputSchema: schema({ selector: selectorSchema }) },
    { name: 'browser_close', description: 'Close and join the owned browser session.', inputSchema: schema({}) },
    { name: 'draft_check', description: 'Deterministic Guardian validation of a declarative integration plan. Does not approve.', inputSchema: schema({ plan: anyPlan }) },
    { name: 'draft_write', description: 'Compile a canonical versioned candidate, strict schemas and typed wrapper. Cannot self-approve.', inputSchema: schema({ plan: anyPlan, minter: { type: 'string', minLength: 1, maxLength: 160 } }) },
  ];
  function planInScope(plan) {
    checkPlan(plan);
    if (!plan.origins.every(origin => origins.includes(origin))) fail('ORIGIN_DENIED', 'Draft exceeds mint harness approved origins');
  }
  function close() {
    const current = session; session = undefined;
    closing = closing.then(() => current?.close());
    return closing;
  }
  async function call(name, args, { signal } = {}) {
    if (typeof name !== 'string') fail('TOOL_UNKNOWN', 'Tool name must be a string');
    if (busy) fail('BUSY', 'Mint harness runs one owned operation at a time');
    busy = true;
    const abort = () => { void close(); };
    signal?.addEventListener('abort', abort, { once: true });
    try {
      cancelled(signal);
      switch (name) {
        case 'draft_check':
          keys(args, ['plan']); planInScope(args.plan); return { valid: true, approval: 'required', policy: 'public-read-only-get-head' };
        case 'draft_write': {
          keys(args, ['plan', 'minter']); planInScope(args.plan);
          const candidate = await compileCandidate(root, args.plan, { minter: args.minter, createdAt: new Date().toISOString(), sourceUrls: args.plan.actions.filter(action => action.kind === 'navigate').map(action => new URL(action.url.path, action.url.origin).href) });
          return { directory: candidate.directory, digest: candidate.digest, files: candidate.files, approval: 'required' };
        }
        case 'browser_close': keys(args, []); await close(); return { closed: true };
        case 'browser_open':
          keys(args, ['url']);
          session ??= new BrowserSession(origins, { executablePath });
          return await session.open(args.url);
        case 'browser_snapshot': keys(args, []); if (!session) fail('SESSION_CLOSED', 'Open a page first'); return await session.snapshot();
        case 'browser_fill':
          keys(args, ['selector', 'value']); checkSelector(args.selector); if (!session) fail('SESSION_CLOSED', 'Open a page first'); return await session.fill(args.selector, args.value);
        case 'browser_click':
          keys(args, ['selector']); checkSelector(args.selector); if (!session) fail('SESSION_CLOSED', 'Open a page first'); return await session.click(args.selector);
        default: fail('TOOL_UNKNOWN', 'Unknown mint tool');
      }
    } catch (error) {
      if (name.startsWith('browser_')) await close();
      if (signal?.aborted) fail('CANCELLED', 'Mint operation cancelled', { possiblyDispatched: name.startsWith('browser_') });
      throw error;
    } finally {
      signal?.removeEventListener('abort', abort);
      busy = false;
    }
  }
  return { tools, call, close };
}
export async function createServedHarness(directory, options = {}) {
  const artifact = await approvedArtifact(directory);
  return {
    tools: [{ name: artifact.plan.id, description: artifact.plan.description, inputSchema: artifact.plan.inputSchema, outputSchema: artifact.plan.outputSchema }],
    async call(name, args, context = {}) {
      if (name !== artifact.plan.id) fail('TOOL_UNKNOWN', 'Unknown integration tool');
      // Recheck every call so edits after server startup cannot retain approval.
      const current = await approvedArtifact(directory);
      if (current.digest !== artifact.digest) fail('DIGEST_MISMATCH', 'Artifact changed after server startup');
      return runArtifact(directory, args, { ...options, signal: context.signal });
    },
    async close() {},
  };
}

// Small stdio JSON-RPC transport: protocol I/O stays on stdout; no model runtime.
export function createMcpServer(harness, { input = process.stdin, output = process.stdout, maxJobs = 2 } = {}) {
  const jobs = new Map();
  // Requests this server sends to the client (elicitation), keyed by our own id.
  const outgoing = new Map();
  let outgoingSerial = 0;
  let stopping = false;
  let initialized = false;
  const peer = { protocolVersion: undefined, capabilities: {}, request: requestClient, notify: (method, params) => write({ jsonrpc: '2.0', method, params }) };
  const write = message => { if (!output.destroyed) output.write(`${JSON.stringify(message)}\n`); };
  const reply = (id, result) => write({ jsonrpc: '2.0', id, result });
  const rpcError = (id, code, message) => write({ jsonrpc: '2.0', id, error: { code, message } });
  function requestClient(method, params, { signal } = {}) {
    cancelled(signal);
    if (stopping) fail('SESSION_CLOSED', 'Server shutting down');
    const id = `hearth-${++outgoingSerial}`;
    return new Promise((resolve, reject) => {
      const abort = () => {
        outgoing.delete(id);
        write({ jsonrpc: '2.0', method: 'notifications/cancelled', params: { requestId: id, reason: 'tool call stopped' } });
        reject(new IntegrationError('CANCELLED', 'Client request cancelled', { possiblyDispatched: true }));
      };
      signal?.addEventListener('abort', abort, { once: true });
      const settle = then => value => { signal?.removeEventListener('abort', abort); then(value); };
      outgoing.set(id, { resolve: settle(resolve), reject: settle(reject) });
      write({ jsonrpc: '2.0', id, method, params });
    });
  }
  function receiveReply(message) {
    const pending = outgoing.get(message.id);
    if (!pending) return;
    outgoing.delete(message.id);
    if (message.error) pending.reject(new IntegrationError('CLIENT_REQUEST_FAILED', String(message.error.message ?? 'Client request failed').slice(0, 2000), { rpcCode: message.error.code }));
    else pending.resolve(message.result);
  }
  async function handle(message) {
    if (message?.jsonrpc === '2.0' && message.method === undefined && message.id !== undefined && ('result' in message || 'error' in message)) return receiveReply(message);
    if (!message || message.jsonrpc !== '2.0' || typeof message.method !== 'string') return rpcError(message?.id ?? null, -32600, 'Invalid request');
    const { id, method, params = {} } = message;
    if (method === 'notifications/cancelled') { jobs.get(params.requestId)?.controller.abort(); return; }
    if (id === undefined) return;
    if (stopping) return rpcError(id, -32000, 'Server shutting down');
    if (method === 'initialize') {
      initialized = true;
      const versions = ['2024-11-05', '2025-03-26', '2025-06-18', '2025-11-25'];
      peer.protocolVersion = versions.includes(params.protocolVersion) ? params.protocolVersion : '2025-11-25';
      peer.capabilities = params.capabilities && typeof params.capabilities === 'object' ? params.capabilities : {};
      return reply(id, { protocolVersion: peer.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'hearth-integrations', version: '0.1.0' } });
    }
    if (!initialized) return rpcError(id, -32002, 'Initialize first');
    if (method === 'ping') return reply(id, {});
    if (method === 'tools/list') return reply(id, { tools: harness.tools });
    if (method !== 'tools/call') return rpcError(id, -32601, 'Method not found');
    if (jobs.has(id) || jobs.size >= maxJobs) return rpcError(id, -32000, 'Busy or duplicate request id');
    const controller = new AbortController();
    const job = { controller };
    jobs.set(id, job);
    job.promise = (async () => {
      try {
        // Clients such as Claude Code send _meta (progress tokens) on every call.
        keys(params, ['name'], ['arguments', '_meta'], 'tool call');
        const result = await harness.call(params.name, params.arguments ?? {}, { signal: controller.signal, peer });
        cancelled(controller.signal);
        reply(id, { content: [{ type: 'text', text: JSON.stringify(result) }], structuredContent: result });
      } catch (error) {
        const result = { error: diagnostic(error) };
        reply(id, { isError: true, content: [{ type: 'text', text: JSON.stringify(result) }], structuredContent: result });
      } finally { jobs.delete(id); }
    })();
    await job.promise;
  }
  const reader = createInterface({ input, crlfDelay: Infinity });
  reader.on('line', line => {
    if (line.length > 131072) { rpcError(null, -32600, 'Request exceeds 128 KiB'); return; }
    let message;
    try { message = JSON.parse(line); } catch { rpcError(null, -32700, 'Invalid JSON'); return; }
    void handle(message).catch(error => rpcError(message?.id ?? null, -32603, diagnostic(error).message));
  });
  let resolveDone;
  const done = new Promise(resolve => { resolveDone = resolve; });
  let closing;
  function close() {
    if (closing) return closing;
    stopping = true;
    closing = (async () => {
      reader.close();
      for (const job of jobs.values()) job.controller.abort();
      for (const pending of outgoing.values()) pending.reject(new IntegrationError('SESSION_CLOSED', 'Server shutting down'));
      outgoing.clear();
      await Promise.allSettled([...jobs.values()].map(job => job.promise));
      await harness.close();
      resolveDone();
    })();
    return closing;
  }
  reader.on('close', () => { void close(); });
  return { close, done };
}
