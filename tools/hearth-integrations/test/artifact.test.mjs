import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, rm, readFile, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { compileCandidate, inspectArtifact, approveArtifact, approvedArtifact, generateWrapper } from '../src/index.mjs';
import { planFor, provenance, mcpClient } from './helpers.mjs';

test('Immutable artifact compilation, exact SHA approval and modification refusal', async t => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'hearth-artifact-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const plan = planFor('http://127.0.0.1:9123');
  const first = await compileCandidate(root, plan, provenance(plan.origins[0]));
  const second = await compileCandidate(root, plan, provenance(plan.origins[0]));
  assert.equal(first.digest, second.digest);
  assert.equal(await readFile(path.join(first.directory, 'src/operation.ts'), 'utf8'), generateWrapper(plan));
  await assert.rejects(approvedArtifact(first.directory), { code: 'APPROVAL_REQUIRED' });
  await assert.rejects(approveArtifact(first.directory, '0'.repeat(64), 'operator'), { code: 'DIGEST_MISMATCH' });
  await approveArtifact(first.directory, first.digest, 'operator');
  assert.equal((await approvedArtifact(first.directory)).digest, first.digest);
  const receiptBefore = await approveArtifact(first.directory, first.digest, 'another operator');
  assert.equal(receiptBefore.operator, 'operator', 'Approval cannot overwrite immutable receipt');
  plan.description = 'A new reviewed version';
  const next = await compileCandidate(root, plan, provenance(plan.origins[0]));
  assert.notEqual(next.directory, first.directory);
  await assert.rejects(approvedArtifact(next.directory), { code: 'APPROVAL_REQUIRED' });
  await writeFile(path.join(first.directory, 'src/operation.ts'), 'export const evil = true;');
  await assert.rejects(inspectArtifact(first.directory), { code: 'ARTIFACT_INVALID' });
});

test('stdio initialize and tools/list do not need a browser or model key; mint cannot approve', async t => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'hearth-no-browser-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const client = mcpClient(['mint', '--root', root, '--origins', '["http://127.0.0.1:9123"]'], { HEARTH_BROWSER_EXECUTABLE: '/missing/browser', OPENAI_API_KEY: '', ANTHROPIC_API_KEY: '' });
  t.after(() => client.close());
  assert.equal((await client.initialize()).serverInfo.name, 'hearth-integrations');
  const list = (await client.request('tools/list').response).result.tools;
  assert.ok(list.some(tool => tool.name === 'draft_write'));
  assert.ok(!list.some(tool => /approve/u.test(tool.name)));
  const denied = await client.call('approve', {});
  assert.equal(denied.structuredContent.error.code, 'TOOL_UNKNOWN');
  const check = await client.call('draft_check', { plan: planFor('http://127.0.0.1:9123') });
  assert.equal(check.structuredContent.valid, true);
  const exit = await client.close();
  assert.equal(exit.code, 0);
});

test('typed wrapper binds the expected plan and refuses a different approved plan before browser startup', async t => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'hearth-wrapper-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const plan = planFor('http://127.0.0.1:9123');
  const artifact = await compileCandidate(root, plan, provenance(plan.origins[0]));
  await approveArtifact(artifact.directory, artifact.digest, 'fixture operator');
  const { runArtifact } = await import('../src/index.mjs');
  await assert.rejects(runArtifact(artifact.directory, { query: 'x' }, { expectedPlanDigest: '0'.repeat(64), executablePath: '/missing/browser' }), { code: 'DIGEST_MISMATCH' });
  assert.match(generateWrapper(plan), /expectedPlanDigest: '[a-f0-9]{64}'/u);
});
