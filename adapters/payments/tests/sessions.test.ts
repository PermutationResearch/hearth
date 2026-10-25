import assert from 'node:assert/strict';
import { test } from 'node:test';
import { entryKey } from 'mppx/client';
import { paymentSessionStore } from '../src/sessions.ts';

test('official session channel encoding survives a store restart without losing bigint amounts', async () => {
  let persisted = '{}';
  const kv = {
    async get(key: string) { return (JSON.parse(persisted) as Record<string, string>)[key]; },
    async set(key: string, value: string) { persisted = JSON.stringify({ ...JSON.parse(persisted), [key]: value }); },
    async delete(key: string) { const entries = JSON.parse(persisted); delete entries[key]; persisted = JSON.stringify(entries); },
  };
  const address = '0x1111111111111111111111111111111111111111' as const;
  const hash = `0x${'1'.repeat(64)}` as const;
  const entry = {
    channelId: hash, cumulativeAmount: 9007199254740993n, deposit: 10000000000000000n,
    descriptor: { payer: address, payee: address, token: address, authorizedSigner: address, operator: address, expiringNonceHash: hash, salt: hash },
    escrow: address, chainId: 4217, opened: true, uncertainTopUp: true,
  };
  const store = paymentSessionStore({ payer: 'person-a', signer: 'key-a' }, kv);
  await store.set(entry);
  const restarted = paymentSessionStore({ payer: 'person-a', signer: 'key-a' }, kv);
  assert.deepEqual(await restarted.get(entryKey(entry)), entry);
  const anotherPayer = paymentSessionStore({ payer: 'person-b', signer: 'key-a' }, kv);
  assert.equal(await anotherPayer.get(entryKey(entry)), undefined);
  const anotherKey = paymentSessionStore({ payer: 'person-a', signer: 'key-b' }, kv);
  assert.equal(await anotherKey.get(entryKey(entry)), undefined);
  await restarted.delete(entryKey(entry));
  assert.equal(await store.get(entryKey(entry)), undefined);
});
