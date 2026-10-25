import { spawn, execFile } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { createPublicClient, http } from 'viem';
import { address, chain, helperContext, object, validateService, type Service } from '../src/helper-types.ts';
import type { PreparedResult } from '../src/helper.ts';
import type { Quote } from '../src/purchase.ts';

const MAX_MANIFEST = 1_048_576;
const MAX_HELPER_OUTPUT = 2_097_152;
const SENTINEL = '0x0000000000000000000000000000000000000001';
const packageRoot = fileURLToPath(new URL('../', import.meta.url));
const exec = promisify(execFile);
interface Entry { service: Service; args: Record<string, unknown> }
interface Manifest { wallet_address?: string; services: Entry[] }
interface Options { allowLoopback?: boolean; signal?: AbortSignal }
export interface ServiceReport {
  id: string; mode: Service['mode']; protocol: Service['protocol'];
  status: 'prepared' | 'blocked'; chain: 'not_checked' | 'matched' | 'mismatch';
  token_contract: 'not_checked' | 'present' | 'missing'; observed_chain_id?: number;
  quote?: Quote; signing?: { method: string; broadcasts: boolean };
  error?: string; facilitator: 'not_checked'; upstream_access: 'not_requested'; settlement: 'not_requested';
}
class PreflightError extends Error {}

function manifest(input: unknown, allowLoopback: boolean): Manifest {
  try {
    const raw = object(input);
    if (Object.keys(raw).some(key => !['wallet_address', 'services'].includes(key)) || !Array.isArray(raw.services) || raw.services.length === 0 || raw.services.length > 8) throw new Error();
    if (raw.wallet_address !== undefined) address(String(raw.wallet_address));
    const services = raw.services.map(item => {
      const entry = object(item);
      if (Object.keys(entry).some(key => !['service', 'args'].includes(key))) throw new Error();
      const service = object(entry.service) as unknown as Service;
      if (service.mode === 'direct' && service.headers_env !== undefined) throw new Error();
      helperContext.run({ allow_loopback: allowLoopback }, () => validateService(service));
      return { service: structuredClone(service), args: structuredClone(object(entry.args)) };
    });
    if (new Set(services.map(entry => entry.service.id)).size !== services.length || Buffer.byteLength(JSON.stringify(raw)) > MAX_MANIFEST) throw new Error();
    return { ...(raw.wallet_address === undefined ? {} : { wallet_address: String(raw.wallet_address) }), services };
  } catch { throw new PreflightError('invalid preflight manifest'); }
}

/** The fixed child receives only prepare. Its deadline, cancellation and output cap are owned here. */
async function prepare(entry: Entry, wallet: string, signal: AbortSignal, allowLoopback: boolean): Promise<PreparedResult> {
  signal.throwIfAborted();
  const child = spawn(process.execPath, [fileURLToPath(new URL('../src/helper-cli.ts', import.meta.url))], { stdio: ['pipe', 'pipe', 'pipe'] });
  let problem = false;
  let length = 0;
  const chunks: Buffer[] = [];
  child.stdout.on('data', (data: Buffer) => {
    length += data.length;
    if (length > MAX_HELPER_OUTPUT) { problem = true; child.kill('SIGKILL'); }
    else chunks.push(data);
  });
  child.stderr.resume();
  child.stdin.on('error', () => { problem = true; });
  const abort = () => child.kill('SIGKILL');
  signal.addEventListener('abort', abort, { once: true });
  const deadline = setTimeout(abort, 60_000);
  const closed = new Promise<number | null>(resolve => {
    child.on('error', () => { problem = true; });
    child.once('close', code => resolve(code));
  });
  const purchase = randomUUID();
  child.stdin.end(JSON.stringify({ op: 'prepare', purchase_id: purchase, service: entry.service, arguments: entry.args, wallet_address: wallet, resource: `https://hearth.invalid/qualification/${purchase}`, allow_loopback: allowLoopback }));
  try {
    const code = await closed;
    if (problem || signal.aborted || code !== 0) throw new PreflightError('preparation_unavailable');
    const response = JSON.parse(Buffer.concat(chunks).toString('utf8')) as { ok: boolean; value: PreparedResult };
    if (!response.ok) throw new PreflightError('prepare_rejected');
    return response.value;
  } finally { clearTimeout(deadline); signal.removeEventListener('abort', abort); }
}

async function sourceIdentity() {
  const hash = createHash('sha256');
  const files = ['package.json', 'package-lock.json', 'qualification/preflight.ts', ...(await readdir(new URL('../src/', import.meta.url))).filter(name => name.endsWith('.ts')).map(name => `src/${name}`)].sort();
  for (const file of files) { hash.update(file); hash.update('\0'); hash.update(await readFile(new URL(`../${file}`, import.meta.url))); }
  let commit: string | null = null;
  try {
    const result = await exec('git', ['rev-parse', 'HEAD'], { cwd: packageRoot, timeout: 1_000 });
    if (/^[0-9a-f]{40}\s*$/.test(result.stdout)) commit = result.stdout.trim();
  } catch { /* Installed source need not include Git metadata. */ }
  return { commit, code_sha256: hash.digest('hex'), git_commit_alone_does_not_attest_working_tree: true };
}

/** This report prepares unsigned offers only. It is never a broker purchase or wallet qualification. */
export async function runPreflight(input: unknown, options: Options = {}) {
  const selected = manifest(input, options.allowLoopback === true); // Validate every entry before network access.
  const wallet = selected.wallet_address ?? SENTINEL;
  const source = await sourceIdentity();
  const controller = new AbortController();
  const abort = () => controller.abort();
  options.signal?.addEventListener('abort', abort, { once: true });
  if (options.signal?.aborted) abort();
  const deadline = setTimeout(abort, 180_000);
  const services: ServiceReport[] = [];
  try {
    for (const entry of selected.services) {
      const service = entry.service;
      const report: ServiceReport = { id: service.id, mode: service.mode, protocol: service.protocol, status: 'blocked', chain: 'not_checked', token_contract: 'not_checked', facilitator: 'not_checked', upstream_access: 'not_requested', settlement: 'not_requested' };
      try {
        controller.signal.throwIfAborted();
        const client = createPublicClient({ transport: http(service.rpc_url, { timeout: 15_000, retryCount: 0, fetchOptions: { signal: controller.signal } }) });
        report.observed_chain_id = await client.getChainId();
        report.chain = report.observed_chain_id === chain(service) ? 'matched' : 'mismatch';
        if (report.chain !== 'matched') throw new PreflightError('rpc_network_mismatch');
        const code = await client.getCode({ address: service.asset, blockTag: 'latest' });
        report.token_contract = code && code !== '0x' ? 'present' : 'missing';
        if (report.token_contract !== 'present') throw new PreflightError('token_contract_missing');
        const value = await prepare(entry, wallet, controller.signal, options.allowLoopback === true);
        const q = value.quote;
        // Explicit public projection; never serialize the helper's prepared material or wallet params.
        report.quote = { protocol: q.protocol, network: q.network, asset: q.asset, recipient: q.recipient, amount: q.amount, expiresAt: q.expiresAt, offerDigest: q.offerDigest, requestDigest: q.requestDigest };
        report.signing = { method: value.signing.method, broadcasts: value.signing.broadcasts };
        report.status = 'prepared';
      } catch (error) { report.error = error instanceof PreflightError ? error.message : controller.signal.aborted ? 'preflight_cancelled' : 'rpc_or_helper_unavailable'; }
      services.push(report);
    }
  } finally { clearTimeout(deadline); options.signal?.removeEventListener('abort', abort); }
  return { schema_version: 1, at: new Date().toISOString(), source, runtime: { node: process.version }, status: services.every(service => service.status === 'prepared') ? 'prepared' as const : 'blocked' as const,
    wallet: { address: wallet, kind: selected.wallet_address ? 'supplied_public_address' as const : 'inert_sentinel' as const, qualification: 'not_requested' as const },
    effects: 'unsigned_prepare_and_read_only_rpc_only', services };
}

if (import.meta.main) {
  const controller = new AbortController();
  const stop = () => controller.abort();
  process.once('SIGINT', stop); process.once('SIGTERM', stop);
  try {
    const args = process.argv.slice(2);
    if (args.length !== 4 || args[0] !== '--manifest' || args[2] !== '--out') throw new PreflightError('usage: --manifest <json> --out <report.json>');
    if ((await stat(args[1])).size > MAX_MANIFEST) throw new PreflightError('invalid preflight manifest');
    const report = await runPreflight(JSON.parse(await readFile(args[1], 'utf8')), { signal: controller.signal });
    await writeFile(args[3], `${JSON.stringify(report, null, 2)}\n`, { mode: 0o600 });
    console.log(`Preflight ${report.status}: ${report.services.length} service(s); no signature or payment requested.`);
    process.exitCode = report.status === 'prepared' ? 0 : 1;
  } catch (error) {
    console.error(error instanceof PreflightError ? error.message : 'preflight input or infrastructure failure'); process.exitCode = 2;
  } finally { process.removeListener('SIGINT', stop); process.removeListener('SIGTERM', stop); }
}
