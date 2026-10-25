// Public UI regression proofs. Deliberate defects run in a disposable source copy.
import assert from 'node:assert/strict';
import { cp, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { stripVTControlCharacters } from 'node:util';

const source = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const root = await mkdtemp(join(tmpdir(), 'hearth-purchase-guards-'));
const target = join(root, 'console');
const test = 'tests/purchase-controls.test.tsx';
const guards = [
  { name: 'approved quote is unchanged', match: 'refuses changed approval terms',
    from: 'if (consentSnapshot(purchase) !== consent)', to: 'if (false && consentSnapshot(purchase) !== consent)' },
  { name: 'linked payer account matches', match: 'refuses the wallet action after the connected account changes',
    from: 'if (!Array.isArray(accounts) || !sameAddress(accounts[0], purchase.wallet_address))', to: 'if (false && (!Array.isArray(accounts) || !sameAddress(accounts[0], purchase.wallet_address)))' },
  { name: 'wallet chain matches', match: 'refuses the wallet action after the connected chain changes',
    from: 'if (typeof chain !== "string" || !/^0x[0-9a-f]+$/i.test(chain) || BigInt(chain) !== BigInt(purchase.chain_id))', to: 'if (false && (typeof chain !== "string" || !/^0x[0-9a-f]+$/i.test(chain) || BigInt(chain) !== BigInt(purchase.chain_id)))' },
  { name: 'signed amount matches quote', match: 'refuses a signing amount',
    from: 'message.value !== q.amount || ', to: '' },
  { name: 'wallet methods are whitelisted', match: 'never forwards an unsupported wallet RPC method',
    from: 'throw new Error("Unsupported wallet payment action.");', to: 'return instruction;' },
  { name: 'known broadcast survives navigation', match: 'submits a known MPP broadcast after its view unmounts',
    from: 'if (!active() && !instruction.broadcasts)', to: 'if (!active())' },
  { name: 'MPP requires durable arming', match: 'refuses the mpp wallet action in broker state approved',
    from: 'if (purchase.state !== "submitted")', to: 'if (false && purchase.state !== "submitted")' },
  { name: 'x402 requires approval state', match: 'refuses the x402 wallet action in broker state submitted',
    from: 'if (purchase.state !== "approved")', to: 'if (false && purchase.state !== "approved")' },
  { name: 'unmounted signature cancellation is accounted', match: 'stops a signature-only purchase when its view unmounts', file: 'src/payments/PurchaseControls.tsx',
    from: 'try { remember(await api.post<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchase.id)}/cancel`)); }',
    to: 'try { if (mounted.current) remember(await api.post<Purchase>(`/api/v1/purchases/${encodeURIComponent(purchase.id)}/cancel`)); }' },
  { name: 'known transfer survives submit transport failure', match: 'recovers the same known MPP transfer after repeated', file: 'src/payments/recovery.ts',
    from: 'localStorage.setItem(key(person, thread, purchase), JSON.stringify({ transaction_hash: transfer.transaction_hash }));',
    to: 'localStorage.removeItem(key(person, thread, purchase));' },
  { name: 'transfer recovery is account scoped', match: "keeps a known MPP transfer out of bob's thread-1 recovery actions", file: 'src/payments/recovery.ts',
    from: 'JSON.stringify([person, thread, purchase])', to: 'JSON.stringify(["shared", thread, purchase])' },
  { name: 'transfer recovery is thread scoped', match: "keeps a known MPP transfer out of alice's thread-2 recovery actions", file: 'src/payments/recovery.ts',
    from: 'JSON.stringify([person, thread, purchase])', to: 'JSON.stringify([person, "shared", purchase])' },
  { name: 'pending transfer waits for broker acknowledgement', match: 'recovers the same known MPP transfer after repeated', file: 'src/payments/recovery.ts',
    from: 'if (purchase.protocol !== "mpp" || !transferAcknowledged(purchase)) return;', to: 'if (purchase.protocol !== "mpp") return;' },
  { name: 'broadcast requires available recovery storage', match: 'does not open a broadcasting wallet action when recovery storage is unavailable', file: 'src/payments/PurchaseControls.tsx',
    from: 'if (approved.signing?.broadcasts) requireTransferStorage();', to: 'if (approved.signing?.broadcasts) void approved;' },
  { name: 'storage failure cannot suppress known broadcast accounting', match: 'still submits a known broadcast when browser storage becomes unavailable', file: 'src/payments/PurchaseControls.tsx',
    from: 'catch { recoveryFailure = `Known transfer ${proof.transaction_hash} could not be saved in this browser. Keep this reference for recovery.`; }',
    to: 'catch { throw new Error("Storage failed"); }' },
];
function run(pattern) {
  const result = spawnSync(process.execPath, [join(source, 'node_modules/vitest/vitest.mjs'), 'run', test, ...(pattern ? ['-t', pattern] : [])], {
    cwd: target, encoding: 'utf8', env: { ...process.env, CI: '1', NO_COLOR: '1' }, timeout: 90_000,
  });
  return { status: result.status, output: stripVTControlCharacters(`${result.stdout ?? ''}\n${result.stderr ?? ''}`) };
}
try {
  await cp(source, target, { recursive: true, filter: file => !['node_modules', 'dist', 'e2e-out'].some(name => file === join(source, name) || file.startsWith(join(source, name) + '/')) });
  await symlink(join(source, 'node_modules'), join(target, 'node_modules'));
  const baseline = run();
  assert.equal(baseline.status, 0, `baseline failed:\n${baseline.output}`);
  for (const guard of guards) {
    const file = join(target, guard.file ?? 'src/payments/handoff.ts');
    const original = await readFile(file, 'utf8');
    assert.equal(original.split(guard.from).length, 2, `guard changed: ${guard.name}`);
    await writeFile(file, original.replace(guard.from, guard.to));
    const result = run(guard.match);
    await writeFile(file, original);
    assert.equal(result.status, 1, `mutation did not fail normally: ${guard.name}\n${result.output}`);
    assert.match(result.output, /Tests\s+1 failed/, `failure did not run one guarding test: ${guard.name}\n${result.output}`);
    console.log(`CAUGHT ${guard.name}`);
  }
  console.log(`All ${guards.length} purchase handoff defects caught.`);
} finally {
  await rm(root, { recursive: true, force: true });
}
