import { createHash } from 'node:crypto';
import { readFile, writeFile, mkdir, readdir, lstat } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkPlan, keys, text, checkRequest, FORMAT } from './guardian.mjs';
import { fail } from './errors.mjs';
import { executePlan } from './browser.mjs';

export function canonical(value) {
  if (Array.isArray(value)) return `[${value.map(canonical).join(',')}]`;
  if (value && typeof value === 'object') return `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${canonical(value[key])}`).join(',')}}`;
  return JSON.stringify(value);
}
export const json = value => `${canonical(value)}\n`;
const FACTORY_CLI = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../bin/hearth-integrations.mjs');
const sha256 = value => createHash('sha256').update(value).digest('hex');
const FILES = ['README.md', 'input.schema.json', 'manifest.json', 'mcp.json', 'output.schema.json', 'plan.json', 'provenance.json', 'src/operation.ts'];
function checkProvenance(provenance, plan) {
  keys(provenance, ['minter', 'createdAt', 'sourceUrls'], [], 'provenance');
  text(provenance.minter, 'minter', 160);
  if (typeof provenance.createdAt !== 'string' || Number.isNaN(Date.parse(provenance.createdAt)) || new Date(provenance.createdAt).toISOString() !== provenance.createdAt) fail('PLAN_INVALID', 'createdAt must be an ISO timestamp');
  if (!Array.isArray(provenance.sourceUrls) || provenance.sourceUrls.length > 16) fail('PLAN_INVALID', 'Invalid provenance source URLs');
  for (const url of provenance.sourceUrls) checkRequest(url, 'GET', plan.origins);
}
function typeOf(schema) {
  if (schema.type === 'array') return `Array<${typeOf(schema.items)}>`;
  return schema.enum ? schema.enum.map(item => JSON.stringify(item)).join(' | ') : 'string';
}
function interfaceType(name, schema) {
  return `export interface ${name} {\n${Object.entries(schema.properties).map(([key, value]) => `  ${JSON.stringify(key)}: ${typeOf(value)};`).join('\n')}\n}`;
}
export function generateWrapper(plan) {
  checkPlan(plan);
  return `// Generated deterministically by Hearth. plan.json is authoritative.\nimport { runArtifact } from '@hearth/integrations';\n\n${interfaceType('Input', plan.inputSchema)}\n\n${interfaceType('Output', plan.outputSchema)}\n\nexport async function operation(artifactDirectory: string, input: Input, options: { signal?: AbortSignal } = {}): Promise<Output> {\n  return runArtifact(artifactDirectory, input, { ...options, expectedPlanDigest: '${sha256(canonical(plan))}' }) as Promise<Output>;\n}\n`;
}
function sources(plan, provenance) {
  checkPlan(plan); checkProvenance(provenance, plan);
  const manifest = { format: FORMAT, id: plan.id, description: plan.description, plan: 'plan.json', inputSchema: 'input.schema.json', outputSchema: 'output.schema.json', wrapper: 'src/operation.ts', approval: 'local-digest', mcp: 'mcp.json' };
  return {
    'plan.json': json(plan),
    'input.schema.json': json(plan.inputSchema),
    'output.schema.json': json(plan.outputSchema),
    'manifest.json': json(manifest),
    'provenance.json': json(provenance),
    'src/operation.ts': generateWrapper(plan),
    'mcp.json': json({ transport: 'stdio', command: 'hearth-integrations', args: ['serve', '--artifact', '.'], note: 'Resolve artifact directory to an absolute path. inspect --client emits client-ready configuration.' }),
    'README.md': `# ${plan.id}\n\n${plan.description}\n\nThis is a ${FORMAT} candidate. plan.json is authoritative; src/operation.ts is a deterministic typed wrapper. Runtime interprets the plan and does not execute generated source.\n\nRun hearth-integrations inspect --artifact <absolute-directory> to review the exact candidate SHA. A local operator must approve that SHA before run or serve. Mint tools cannot approve. Approval is local trust, not a security seal or Hearth remote verification.\n\nApproved origins: ${plan.origins.join(', ')}. Only GET/HEAD requests are supported. Redirects, authentication, writes, WebSockets and downloads are unsupported. GET requests can have site-specific effects; review the actual public site.\n\nAll input and output fields are required. Extraction arrays return at most maxItems rows, in DOM order. Oversized text fails. Selector breakage fails with diagnostics; there is no automatic repair or retry.\n`,
  };
}
function sourceDigest(files) { return sha256(canonical(FILES.map(name => [name, files[name]]))); }
async function readJson(file) {
  const value = await readFile(file, 'utf8');
  if (value.length > 131072) fail('ARTIFACT_INVALID', 'Artifact source exceeds 128 KiB');
  try { return JSON.parse(value); } catch { fail('ARTIFACT_INVALID', `Invalid JSON in ${path.basename(file)}`); }
}
async function entries(directory, prefix = '') {
  const result = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const name = `${prefix}${entry.name}`;
    if (entry.isSymbolicLink()) fail('ARTIFACT_INVALID', 'Artifact symlinks are unsupported');
    if (entry.isDirectory() && name === 'src') result.push(...await entries(path.join(directory, entry.name), `${name}/`));
    else result.push(name);
  }
  return result.sort();
}
export async function inspectArtifact(directory) {
  directory = path.resolve(directory);
  if ((await lstat(directory)).isSymbolicLink()) fail('ARTIFACT_INVALID', 'Artifact directory cannot be a symlink');
  const actual = await entries(directory);
  if (canonical(actual) !== canonical(FILES)) fail('ARTIFACT_INVALID', 'Unexpected or missing artifact files', { files: actual });
  const plan = await readJson(path.join(directory, 'plan.json'));
  const provenance = await readJson(path.join(directory, 'provenance.json'));
  const expected = sources(plan, provenance);
  const contents = {};
  for (const name of FILES) {
    const file = path.join(directory, name);
    if ((await lstat(file)).size > 131072) fail('ARTIFACT_INVALID', 'Artifact source exceeds 128 KiB');
    contents[name] = await readFile(file, 'utf8');
    if (contents[name] !== expected[name]) fail('ARTIFACT_INVALID', `Noncanonical or modified generated source: ${name}`);
  }
  return { directory, digest: sourceDigest(contents), plan, provenance, files: FILES, client: clientConfig(directory, plan.id) };
}
export async function compileCandidate(root, plan, provenance) {
  const files = sources(plan, provenance);
  const digest = sourceDigest(files);
  const directory = path.resolve(root, plan.id, digest);
  await mkdir(path.dirname(directory), { recursive: true });
  try { await mkdir(directory); }
  catch (error) {
    if (error.code !== 'EEXIST') throw error;
    const existing = await inspectArtifact(directory);
    if (existing.digest !== digest) fail('ARTIFACT_INVALID', 'Existing immutable version differs');
    return existing;
  }
  await mkdir(path.join(directory, 'src'));
  for (const name of FILES) await writeFile(path.join(directory, name), files[name], { flag: 'wx', mode: 0o600 });
  return inspectArtifact(directory);
}
const receiptFile = (directory, digest) => path.resolve(directory, '..', '..', '.approvals', `${digest}.json`);
export async function approveArtifact(directory, expectedDigest, operator) {
  if (typeof expectedDigest !== 'string' || !/^[a-f0-9]{64}$/u.test(expectedDigest)) fail('APPROVAL_REQUIRED', 'Supply the inspected candidate SHA explicitly');
  text(operator, 'operator', 160);
  const artifact = await inspectArtifact(directory);
  if (artifact.digest !== expectedDigest) fail('DIGEST_MISMATCH', 'Candidate SHA does not match inspected artifact');
  const receipt = { format: 'hearth.local-approval.v1', digest: artifact.digest, operator, approvedAt: new Date().toISOString(), boundary: 'local-operator' };
  const file = receiptFile(artifact.directory, artifact.digest);
  await mkdir(path.dirname(file), { recursive: true });
  try { await writeFile(file, json(receipt), { flag: 'wx', mode: 0o600 }); }
  catch (error) { if (error.code !== 'EEXIST') throw error; return verifyApproval(artifact); }
  return receipt;
}
async function verifyApproval(artifact) {
  let receipt;
  try { receipt = await readJson(receiptFile(artifact.directory, artifact.digest)); }
  catch (error) { if (error.code === 'ENOENT') fail('APPROVAL_REQUIRED', 'Exact artifact SHA requires local operator approval'); throw error; }
  keys(receipt, ['format', 'digest', 'operator', 'approvedAt', 'boundary'], [], 'approval receipt');
  if (receipt.format !== 'hearth.local-approval.v1' || receipt.digest !== artifact.digest || receipt.boundary !== 'local-operator') fail('APPROVAL_REQUIRED', 'Invalid local approval receipt');
  text(receipt.operator, 'operator', 160);
  if (typeof receipt.approvedAt !== 'string' || Number.isNaN(Date.parse(receipt.approvedAt))) fail('APPROVAL_REQUIRED', 'Invalid approval time');
  return receipt;
}
export async function approvedArtifact(directory) {
  const artifact = await inspectArtifact(directory);
  await verifyApproval(artifact);
  return artifact;
}
export async function runArtifact(directory, input, options = {}) {
  const artifact = await approvedArtifact(directory);
  if (options.expectedPlanDigest !== undefined && options.expectedPlanDigest !== sha256(canonical(artifact.plan))) fail('DIGEST_MISMATCH', 'Typed wrapper does not match the approved plan');
  return executePlan(artifact.plan, input, options);
}
export function clientConfig(directory, id) {
  return { mcpServers: { [id]: { command: process.execPath, args: [FACTORY_CLI, 'serve', '--artifact', path.resolve(directory)] } } };
}
