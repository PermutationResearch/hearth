import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { cp, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const exec = promisify(execFile);
const root = fileURLToPath(new URL('../', import.meta.url));
const cases = [
  ['linked-wallet-proof', 'helper-x402.ts', "typeof signature === 'string' && await verifyTypedData({ ...typedData, address: p.wallet_address, signature: signature as Hex })", 'true', 'a signature for another wallet'],
  ['independent-chain-evidence', 'helper-x402.ts', 'await verifySettlement(service, p, receipt, payload);', '', 'facilitator JSON receipt'],
  ['expiry-before-settlement', 'helper-x402.ts', 'live();\n    receipt = await server.settlePayment', 'receipt = await server.settlePayment', 'expiry during asynchronous'],
  ['expired-transfer-memo-binding', 'helper-mpp.ts', 'Attribution.verifyChallengeBinding(log.args.memo, c.challenge.id)', 'true', 'expired MPP hash from another'],
  ['bounded-cli-input', 'helper-cli.ts', "requireThat(size <= MAX_INPUT, 'payment helper input exceeds its limit');", '', 'one-command CLI emits'],
  ['get-query-input', 'helper-io.ts', "if (method === 'GET') for", 'if (false) for', 'GET vendor arguments'],
  ['wait-existing-transaction', 'helper-io.ts', 'rpc(service).waitForTransactionReceipt({ hash, timeout: 15_000, pollingInterval: 250, checkReplacement: false, retryCount: 0 })', 'rpc(service).getTransactionReceipt({ hash })', 'pending .* receipt can confirm'],
  ['mpp-expiry-after-connect', 'helper-mpp.ts', 'if (Math.floor(Date.now() / 1000) >= p.quote.expiresAt) throw expiredDuringConnect;', '', 'MPP expiry while MCP connects'],
  ['retain-verified-mpp-settlement', 'helper-mpp.ts', "result = null; fulfillment = error === expiredDuringConnect ? 'failed' : 'uncertain';", 'throw error;', 'verified MPP settlement survives'],
  ['retain-mpp-request-resolution-settlement', 'helper-mpp.ts', "catch { return { receipt, settlement: { reference: receipt.reference, amount: p.quote.amount }, result: null, fulfillment: 'failed' }; }", 'catch (error) { throw error; }', 'verified MPP settlement survives.*vendor credentials'],
  ['retain-x402-body-settlement', 'helper-x402.ts', "catch { result = null; fulfillment = 'uncertain'; }", 'catch (error) { throw error; }', 'x402 receipt survives'],
] as const;
const selected = process.argv.slice(2);
assert.ok(selected.every(name => cases.some(item => item[0] === name)), 'unknown helper mutation');
const temp = await mkdtemp(join(tmpdir(), 'hearth-helper-mutations-'));
try {
  await Promise.all(['src', 'tests', 'package.json'].map(path => cp(join(root, path), join(temp, path), { recursive: true })));
  await symlink(join(root, 'node_modules'), join(temp, 'node_modules'), 'dir');
  for (const [name, file, before, after, pattern] of cases) {
    if (selected.length && !selected.includes(name)) continue;
    const path = join(temp, 'src', file);
    const source = await readFile(path, 'utf8');
    assert.equal(source.split(before).length, 2, `${name}: exactly one guard must match`);
    await writeFile(path, source.replace(before, after));
    let caught = false;
    try {
      await exec(process.execPath, ['--test', '--test-reporter=tap', `--test-name-pattern=${pattern}`, 'tests/helper.test.ts'], { cwd: temp });
    } catch (error) {
      const result = error as { stdout?: string; stderr?: string };
      caught = /not ok/.test(result.stdout ?? '') && /ERR_ASSERTION|AssertionError/.test(result.stdout ?? '') && !/SyntaxError|ERR_MODULE|ERR_PACKAGE_PATH/.test(result.stderr ?? '');
    } finally { await writeFile(path, source); }
    assert.ok(caught, `${name}: its public regression must fail with the guard removed`);
    console.log(`CAUGHT ${name}`);
  }
} finally { await rm(temp, { recursive: true, force: true }); }
