#!/usr/bin/env node
import { readFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { checkPlan, compileCandidate, inspectArtifact, approveArtifact, runArtifact, callArtifact, createMintHarness, createServedHarness, createAskHarness, createMcpServer, diagnostic } from '../src/index.mjs';

function argumentsOf(args) {
  const values = {};
  for (let index = 0; index < args.length; index += 2) {
    const key = args[index];
    if (!/^--[a-z]+$/u.test(key) || !args[index + 1] || Object.hasOwn(values, key)) throw new Error('Options require one value each; no duplicate flags');
    values[key.slice(2)] = args[index + 1];
  }
  return values;
}
function required(options, name) { if (!options[name]) throw new Error(`Missing --${name}`); return options[name]; }
const readJson = async file => JSON.parse(await readFile(file, 'utf8'));
const print = value => process.stdout.write(`${JSON.stringify(value, null, 2)}\n`);
async function main() {
  const command = process.argv[2];
  const options = argumentsOf(process.argv.slice(3));
  const allowed = { mint: ['root', 'origins'], inspect: ['artifact', 'client'], check: ['plan'], draft: ['root', 'plan', 'minter'], approve: ['artifact', 'sha', 'operator'], serve: ['artifact'], ask: ['state'], run: ['artifact', 'input'], call: ['artifact', 'input'] };
  if (!allowed[command] || Object.keys(options).some(key => !allowed[command].includes(key))) throw new Error('Usage: hearth-integrations mint|inspect|check|draft|approve|serve|ask|run|call; see README.md for flags');
  if (command === 'check') { checkPlan(await readJson(required(options, 'plan'))); print({ valid: true, approval: 'required' }); }
  else if (command === 'draft') {
    const plan = await readJson(required(options, 'plan'));
    const artifact = await compileCandidate(required(options, 'root'), plan, { minter: required(options, 'minter'), createdAt: new Date().toISOString(), sourceUrls: plan.origins });
    print({ directory: artifact.directory, digest: artifact.digest, files: artifact.files, approval: 'required' });
  } else if (command === 'inspect') {
    const artifact = await inspectArtifact(required(options, 'artifact'));
    print(options.client ? artifact.client : artifact);
  } else if (command === 'approve') print(await approveArtifact(required(options, 'artifact'), required(options, 'sha'), required(options, 'operator')));
  else if (command === 'run') print(await runArtifact(required(options, 'artifact'), JSON.parse(required(options, 'input'))));
  else if (command === 'call') {
    const controller = new AbortController();
    const stop = () => controller.abort();
    process.on('SIGINT', stop); process.on('SIGTERM', stop);
    try { print(await callArtifact(required(options, 'artifact'), JSON.parse(required(options, 'input')), { signal: controller.signal })); }
    finally { process.off('SIGINT', stop); process.off('SIGTERM', stop); }
  }
  else {
    const harness = command === 'mint'
      ? createMintHarness({ root: path.resolve(required(options, 'root')), origins: JSON.parse(required(options, 'origins')) })
      : command === 'ask' ? createAskHarness({ stateDir: path.resolve(options.state ?? path.join(os.homedir(), '.hearth', 'payment-approvals')) }) : await createServedHarness(required(options, 'artifact'));
    const server = createMcpServer(harness, { maxJobs: command === 'mint' || command === 'ask' ? 1 : 2 });
    const stop = () => { void server.close(); };
    process.on('SIGINT', stop); process.on('SIGTERM', stop);
    try { await server.done; }
    finally { process.off('SIGINT', stop); process.off('SIGTERM', stop); }
  }
}
main().catch(error => { process.stderr.write(`${JSON.stringify({ error: diagnostic(error) })}\n`); process.exitCode = 1; });
