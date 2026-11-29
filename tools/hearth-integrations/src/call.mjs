import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { approvedArtifact, canonical } from './artifact.mjs';
import { validateData } from './guardian.mjs';
import { IntegrationError, cancelled, diagnostic, fail } from './errors.mjs';

const FACTORY_CLI = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../bin/hearth-integrations.mjs');
const CALL_TIMEOUT_MS = 45000;
const MAX_REPLY_BYTES = 16 * 1024 * 1024;

async function endedWithin(ended, milliseconds) {
  let timer;
  try {
    return await Promise.race([
      ended.then(() => true),
      new Promise(resolve => { timer = setTimeout(() => resolve(false), milliseconds); }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

// This client speaks only to this factory's one-tool `serve` subprocess.
// It is not a registry, user-selected command or general MCP transport.
class ServedToolProcess {
  constructor(directory) {
    this.pending = new Map();
    this.serial = 0;
    this.stderr = '';
    this.closed = false;
    this.child = spawn(process.execPath, [FACTORY_CLI, 'serve', '--artifact', directory], {
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    this.ended = new Promise(resolve => {
      this.child.once('close', (code, signal) => {
        this.closed = true;
        this.rejectPending(new IntegrationError('MCP_EOF', 'Approved integration server ended before replying', { code, signal }));
        resolve({ code, signal });
      });
    });
    this.child.on('error', error => {
      this.rejectPending(new IntegrationError('MCP_START_FAILED', error.message));
    });
    this.child.stdin.on('error', error => {
      this.rejectPending(new IntegrationError('MCP_WRITE_FAILED', error.message));
    });
    this.child.stderr.on('data', chunk => {
      this.stderr = (this.stderr + chunk.toString('utf8')).slice(-8192);
    });
    this.reader = createInterface({ input: this.child.stdout });
    this.reader.on('line', line => this.receive(line));
    this.child.stdout.on('end', () => {
      this.rejectPending(new IntegrationError('MCP_EOF', 'Approved integration server closed its output'));
    });
  }

  receive(line) {
    try {
      if (Buffer.byteLength(line, 'utf8') > MAX_REPLY_BYTES) fail('MCP_REPLY_INVALID', 'Integration reply exceeds 16 MiB');
      const message = JSON.parse(line);
      if (message?.jsonrpc !== '2.0') fail('MCP_REPLY_INVALID', 'Invalid integration JSON-RPC reply');
      const pending = this.pending.get(message.id);
      if (!pending) fail('MCP_REPLY_INVALID', 'Unexpected integration reply id');
      this.pending.delete(message.id);
      if (message.error) pending.reject(new IntegrationError('MCP_PROTOCOL_ERROR', String(message.error.message ?? 'MCP request failed')));
      else pending.resolve(message.result);
    } catch (error) {
      this.rejectPending(error instanceof IntegrationError ? error : new IntegrationError('MCP_REPLY_INVALID', 'Invalid integration JSON reply'));
    }
  }

  rejectPending(error) {
    for (const pending of this.pending.values()) pending.reject(error);
    this.pending.clear();
  }

  write(message) {
    if (this.closed || this.child.stdin.destroyed) fail('MCP_EOF', 'Approved integration server is closed');
    this.child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);
  }

  request(method, params) {
    const id = ++this.serial;
    const response = new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      try { this.write({ id, method, params }); }
      catch (error) { this.pending.delete(id); reject(error); }
    });
    return { id, response };
  }

  close() {
    this.closing ??= (async () => {
      this.child.stdin.end();
      if (!await endedWithin(this.ended, 5000)) {
        this.child.kill('SIGTERM');
        if (!await endedWithin(this.ended, 1000)) this.child.kill('SIGKILL');
      }
      await this.ended;
      this.reader.close();
    })();
    return this.closing;
  }
}

export async function callArtifact(directory, input, { signal, timeout = CALL_TIMEOUT_MS } = {}) {
  cancelled(signal);
  if (!Number.isSafeInteger(timeout) || timeout < 1 || timeout > CALL_TIMEOUT_MS) fail('INPUT_INVALID', 'Call timeout must be between 1 and 45000 milliseconds');
  const artifact = await approvedArtifact(directory);
  validateData(artifact.plan.inputSchema, input);
  cancelled(signal);
  const server = new ServedToolProcess(artifact.directory);
  const controller = new AbortController();
  let possiblyDispatched = false;
  let activeCall;
  let timedOut = false;
  const abort = () => controller.abort();
  const deadline = setTimeout(() => { timedOut = true; controller.abort(); }, timeout);
  const interruption = () => new IntegrationError(timedOut ? 'TIMEOUT' : 'CANCELLED', timedOut ? 'Approved integration call timed out' : 'Approved integration call cancelled', { possiblyDispatched });
  const onAbort = () => {
    if (activeCall !== undefined) {
      try { server.write({ method: 'notifications/cancelled', params: { requestId: activeCall, reason: 'caller stopped integration' } }); }
      catch { /* Shutdown still closes and joins the owned process. */ }
    }
    server.rejectPending(interruption());
  };
  signal?.addEventListener('abort', abort, { once: true });
  controller.signal.addEventListener('abort', onAbort, { once: true });
  if (signal?.aborted) controller.abort();
  const check = () => { if (controller.signal.aborted) throw interruption(); };
  try {
    check();
    const initialization = await server.request('initialize', {
      protocolVersion: '2025-06-18',
      clientInfo: { name: 'hearth-approved-integration-call', version: '0.1.0' },
      capabilities: {},
    }).response;
    if (initialization?.protocolVersion !== '2025-06-18') fail('MCP_CONTRACT_MISMATCH', 'Integration server negotiated an unexpected protocol');
    server.write({ method: 'notifications/initialized' });
    check();
    const listing = await server.request('tools/list', {}).response;
    const tool = listing?.tools?.[0];
    if (listing?.tools?.length !== 1 || tool?.name !== artifact.plan.id
      || canonical(tool.inputSchema) !== canonical(artifact.plan.inputSchema)
      || canonical(tool.outputSchema) !== canonical(artifact.plan.outputSchema)) {
      fail('MCP_CONTRACT_MISMATCH', 'Server must expose the sole approved tool with its exact schemas');
    }
    const current = await approvedArtifact(artifact.directory);
    if (current.digest !== artifact.digest) fail('DIGEST_MISMATCH', 'Approved integration changed before call');
    check();
    // Once submitted, a lost reply cannot establish whether page actions ran.
    possiblyDispatched = true;
    const request = server.request('tools/call', { name: tool.name, arguments: input });
    activeCall = request.id;
    const reply = await request.response;
    activeCall = undefined;
    check();
    if (reply?.isError) {
      const error = reply.structuredContent?.error;
      throw new IntegrationError(error?.code ?? 'INTEGRATION_FAILED', error?.message ?? 'Approved integration tool failed', error?.details ?? { possiblyDispatched: true });
    }
    return validateData(artifact.plan.outputSchema, reply?.structuredContent, 'OUTPUT_INVALID');
  } catch (error) {
    const reported = diagnostic(error);
    throw new IntegrationError(reported.code, reported.message, {
      ...reported.details,
      possiblyDispatched: reported.details.possiblyDispatched ?? possiblyDispatched,
      ...(server.stderr ? { serverDiagnostic: server.stderr } : {}),
    });
  } finally {
    clearTimeout(deadline);
    signal?.removeEventListener('abort', abort);
    controller.signal.removeEventListener('abort', onAbort);
    await server.close();
  }
}
