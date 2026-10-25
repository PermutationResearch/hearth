import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { cp, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const exec = promisify(execFile);
const root = fileURLToPath(new URL('../', import.meta.url));
const checks = [
  ['quote-binding', 'permit.offerDigest !== quote.offerDigest', 'false', 'a changed quote'],
  ['authorization', 'await authorize(permit, quote);', '', 'caller authorization gate'],
  ['amount-cap', 'atomic(permit.maxAmount) < atomic(quote.amount)', 'false', 'authorized amount cap'],
  ['expiry-after-authorization', "await authorize(permit, quote);\n        if (now() >= Math.min(permit.expiresAt, quote.expiresAt))", "await authorize(permit, quote);\n        if (false)", 'expires while authorization'],
  ['submission-once', "if (state !== 'quoted')", 'if (false)', 'submitted at most once'],
];

const temp = await mkdtemp(join(tmpdir(), 'hearth-payment-mutations-'));
try {
  await Promise.all(['src', 'tests', 'package.json'].map(path => cp(join(root, path), join(temp, path), { recursive: true })));
  await symlink(join(root, 'node_modules'), join(temp, 'node_modules'), 'dir');
  const path = join(temp, 'src/purchase.ts');
  const original = await readFile(path, 'utf8');
  for (const [name, from, to, pattern] of checks) {
    assert.ok(original.includes(from), `mutation ${name} must apply`);
    await writeFile(path, original.replace(from, to));
    let caught = false;
    try {
      await exec(process.execPath, ['--test', '--test-reporter=tap', `--test-name-pattern=${pattern}`, 'tests/purchases.test.ts'], { cwd: temp });
    } catch (error) {
      const output = error as { stdout?: string; stderr?: string };
      caught = /not ok/.test(output.stdout ?? '') && !/ERR_MODULE_NOT_FOUND/.test(output.stderr ?? '');
    }
    assert.ok(caught, `mutation ${name} must fail an executed test`);
    console.log(`CAUGHT ${name}`);
  }
  const x402Path = join(temp, 'src/x402.ts');
  const x402Source = await readFile(x402Path, 'utf8');
  const resourceGuard = "if (required.resource?.url !== (policy.resource ?? request.url))";
  assert.ok(x402Source.includes(resourceGuard), 'MCP resource mutation must apply');
  await writeFile(x402Path, x402Source.replace(resourceGuard, 'if (false)'));
  let resourceCaught = false;
  try {
    await exec(process.execPath, ['--test', '--test-reporter=tap', '--test-name-pattern=MCP rejects a challenge', 'tests/protocols.test.ts'], { cwd: temp });
  } catch (error) {
    const output = error as { stdout?: string; stderr?: string };
    resourceCaught = /not ok/.test(output.stdout ?? '') && !/ERR_MODULE_NOT_FOUND/.test(output.stderr ?? '');
  }
  assert.ok(resourceCaught, 'MCP resource mutation must fail an executed test');
  console.log('CAUGHT mcp-resource-binding');
  const proofPath = join(temp, 'src/wallet-proof.ts');
  const proofSource = await readFile(proofPath, 'utf8');
  const verification = 'return await verifyMessage({ message: proof.message, address: proof.address, signature: proof.signature });';
  assert.ok(proofSource.includes(verification), 'wallet-proof mutation must apply');
  await writeFile(proofPath, proofSource.replace(verification, 'return true;'));
  let proofCaught = false;
  try {
    await exec(process.execPath, ['--test', '--test-reporter=tap', '--test-name-pattern=offline EOA proof', 'tests/wallet-proof.test.ts'], { cwd: temp });
  } catch (error) {
    const output = error as { stdout?: string; stderr?: string };
    proofCaught = /not ok/.test(output.stdout ?? '') && !/ERR_MODULE_NOT_FOUND/.test(output.stderr ?? '');
  }
  assert.ok(proofCaught, 'wallet-proof mutation must fail an executed test');
  console.log('CAUGHT wallet-proof-verification');
  await writeFile(proofPath, proofSource);
  const cliPath = join(temp, 'src/wallet-proof-cli.ts');
  const cliSource = await readFile(cliPath, 'utf8');
  const inputBound = 'if (bytes > MAX_PROOF_BYTES)';
  assert.ok(cliSource.includes(inputBound), 'proof input-bound mutation must apply');
  await writeFile(cliPath, cliSource.replace(inputBound, 'if (false)'));
  let boundCaught = false;
  try {
    await exec(process.execPath, ['--test', '--test-reporter=tap', '--test-name-pattern=CLI accepts one bounded', 'tests/wallet-proof.test.ts'], { cwd: temp });
  } catch (error) {
    const output = error as { stdout?: string; stderr?: string };
    boundCaught = /not ok/.test(output.stdout ?? '') && !/ERR_MODULE_NOT_FOUND/.test(output.stderr ?? '');
  }
  assert.ok(boundCaught, 'proof input-bound mutation must fail an executed test');
  console.log('CAUGHT wallet-proof-input-bound');
  const responsePath = join(temp, 'src/response.ts');
  const responseSource = await readFile(responsePath, 'utf8');
  const cancellation = 'if (!response.bodyUsed) await response.body?.cancel();';
  assert.ok(responseSource.includes(cancellation), 'response ownership mutation must apply');
  await writeFile(responsePath, responseSource.replace(cancellation, ''));
  let cleanupCaught = false;
  try {
    await exec(process.execPath, ['--test', '--test-reporter=tap', '--test-name-pattern=cancels', 'tests/protocols.test.ts'], { cwd: temp });
  } catch (error) {
    const output = error as { stdout?: string; stderr?: string };
    cleanupCaught = /not ok/.test(output.stdout ?? '') && !/ERR_MODULE_NOT_FOUND/.test(output.stderr ?? '');
  }
  assert.ok(cleanupCaught, 'response ownership mutation must fail an executed test');
  console.log('CAUGHT response-body-cleanup');
} finally {
  await rm(temp, { recursive: true, force: true });
}
