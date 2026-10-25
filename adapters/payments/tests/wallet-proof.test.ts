import assert from 'node:assert/strict';
import { test } from 'node:test';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { generatePrivateKey, privateKeyToAccount } from 'viem/accounts';
import { verifyEoaWalletProof } from '../src/wallet-proof.ts';

test('offline EOA proof verifies the exact message and account only', async () => {
  const account = privateKeyToAccount(generatePrivateKey());
  const message = 'Hearth wallet link\nDomain: hearth.example\nPerson: person-a\nNonce: fixture-a\nExpires: 2026-10-25T00:00:00Z';
  const signature = await account.signMessage({ message });
  assert.equal(await verifyEoaWalletProof({ message, address: account.address, signature }), true);
  assert.equal(await verifyEoaWalletProof({ message: message + 'changed', address: account.address, signature }), false);
  assert.equal(await verifyEoaWalletProof({ message, address: privateKeyToAccount(generatePrivateKey()).address, signature }), false);
  assert.equal(await verifyEoaWalletProof({ message, address: account.address, signature: '0x' + '0'.repeat(130) }), false);
  assert.equal(await verifyEoaWalletProof({ message, address: 'invalid', signature }), false);
  assert.equal(await verifyEoaWalletProof({ message, address: account.address, signature: '0x' + '0'.repeat(200) }), false);
});

async function runCli(input: string) {
  const child = spawn(process.execPath, ['src/wallet-proof-cli.ts'], { stdio: ['pipe', 'pipe', 'pipe'] });
  let stdout = '';
  let stderr = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
  child.stdin.on('error', error => { if ((error as NodeJS.ErrnoException).code !== 'EPIPE') throw error; });
  child.stdin.end(input);
  const [code] = await once(child, 'close');
  return { code, stdout, stderr };
}

test('CLI accepts one bounded proof and emits no proof material', async () => {
  const account = privateKeyToAccount(generatePrivateKey());
  const message = 'Hearth fixture proof';
  const signature = await account.signMessage({ message });
  const accepted = await runCli(JSON.stringify({ message, address: account.address, signature }));
  assert.deepEqual(accepted, { code: 0, stdout: '{"valid":true}\n', stderr: '' });
  const invalid = await runCli('{malformed');
  assert.deepEqual(invalid, { code: 0, stdout: '{"valid":false}\n', stderr: '' });
  const oversized = await runCli(JSON.stringify({ message, address: account.address, signature, padding: 'x'.repeat(17_000) }));
  assert.deepEqual(oversized, { code: 0, stdout: '{"valid":false}\n', stderr: '' });
});
