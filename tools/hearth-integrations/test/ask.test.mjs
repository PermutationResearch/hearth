import test from 'node:test';
import assert from 'node:assert/strict';
import { mcpClient } from './helpers.mjs';
import { askChoice, OTHER } from '../src/index.mjs';

const pool = { question: 'Which pool should get the 0.05 SOL entry?', options: ['MU / USDC', 'SKHY / USDC', 'SPCX / USDC'], recommended: 'MU / USDC' };
const until = async (check, what) => {
  for (let tries = 0; tries < 200; tries += 1) { if (check()) return; await new Promise(resolve => setTimeout(resolve, 10)); }
  assert.fail(`timed out waiting for ${what}`);
};
async function asked(t, { capabilities, protocolVersion, onRequest, args = pool }) {
  const client = mcpClient(['ask'], {}, { onRequest });
  t.after(() => client.close());
  await client.initialize(capabilities, protocolVersion);
  const result = await client.call('ask_choice', args);
  return { client, result };
}

test('a 2025-11-25 client gets a titled card with the recommendation labelled, not preselected', async t => {
  const { client, result } = await asked(t, {
    capabilities: { elicitation: { form: {} } }, protocolVersion: '2025-11-25',
    onRequest: () => ({ result: { action: 'accept', content: { choice: 'SKHY / USDC' } } }),
  });
  const [card] = client.serverRequests;
  assert.equal(card.method, 'elicitation/create');
  assert.equal(card.params.mode, 'form');
  assert.equal(card.params.message, pool.question);
  assert.deepEqual(card.params.requestedSchema.properties.choice.oneOf.map(option => option.title), ['MU / USDC (recommended)', 'SKHY / USDC', 'SPCX / USDC', OTHER]);
  // Codex 0.163.0 cannot submit a form while an optional text field is empty.
  assert.deepEqual(Object.keys(card.params.requestedSchema.properties), ['choice'], 'the pick card has no optional fields');
  assert.deepEqual(card.params.requestedSchema.required, ['choice']);
  assert.equal(card.params.requestedSchema.properties.choice.default, undefined, 'recommendation must not be a default');
  assert.equal(result.isError, undefined);
  assert.equal(result.structuredContent.status, 'chosen');
  assert.equal(result.structuredContent.choice, 'SKHY / USDC');
});

test('a 2025-06-18 client gets enum names; picking the typed option opens a required text card', async t => {
  const { client, result } = await asked(t, {
    capabilities: { elicitation: {} },
    onRequest: request => ({ result: { action: 'accept', content: request.params.requestedSchema.properties.choice ? { choice: OTHER } : { answer: '  smaller: 0.02 SOL  ' } } }),
  });
  const [pick, typed] = client.serverRequests.map(request => request.params);
  assert.equal(pick.mode, undefined, '2025-06-18 has no mode field');
  assert.deepEqual(pick.requestedSchema.properties.choice.enum, [...pool.options, OTHER]);
  assert.equal(pick.requestedSchema.properties.choice.enumNames[0], 'MU / USDC (recommended)');
  assert.deepEqual(typed.requestedSchema.required, ['answer']);
  assert.equal(typed.requestedSchema.properties.answer.minLength, 1);
  assert.deepEqual([result.structuredContent.status, result.structuredContent.choice, result.structuredContent.answer], ['answered', null, 'smaller: 0.02 SOL']);
});

test('closing the text card is reported, not treated as a pick', async t => {
  const { client, result } = await asked(t, {
    capabilities: { elicitation: {} },
    onRequest: request => ({ result: request.params.requestedSchema.properties.choice ? { action: 'accept', content: { choice: OTHER } } : { action: 'cancel' } }),
  });
  assert.equal(client.serverRequests.length, 2);
  assert.deepEqual([result.structuredContent.status, result.structuredContent.choice], ['cancelled', null]);
});

test('a client without elicitation gets the question back to ask in chat', async t => {
  const { client, result } = await asked(t, { capabilities: {} });
  assert.equal(client.serverRequests.length, 0, 'no card is sent');
  assert.equal(result.structuredContent.status, 'ask_in_chat');
  assert.match(result.structuredContent.instruction, /1\. MU \/ USDC \(recommended\); 2\. SKHY/u);
  assert.match(result.structuredContent.instruction, /Do not pick for them/u);
});

test('a client that advertises cards but refuses this one falls back to chat', async t => {
  const { result } = await asked(t, {
    capabilities: { elicitation: {} },
    onRequest: () => ({ error: { code: -32601, message: 'elicitation unavailable in this mode' } }),
  });
  assert.equal(result.structuredContent.status, 'ask_in_chat');
  assert.match(result.structuredContent.instruction, /refused the choice card/u);
});

test('decline and cancel come back as their own statuses', async t => {
  for (const action of ['decline', 'cancel']) {
    const { result } = await asked(t, { capabilities: { elicitation: {} }, onRequest: () => ({ result: { action } }) });
    assert.equal(result.structuredContent.status, action === 'decline' ? 'declined' : 'cancelled');
    assert.equal(result.structuredContent.choice, null);
    assert.match(result.structuredContent.instruction, /Do not (go ahead|pick)/u);
  }
});

test('a choice that was never offered is refused', async t => {
  const { result } = await asked(t, {
    capabilities: { elicitation: {} },
    onRequest: () => ({ result: { action: 'accept', content: { choice: 'RUG / USDC' } } }),
  });
  assert.equal(result.isError, true);
  assert.equal(result.structuredContent.error.code, 'CLIENT_REPLY_INVALID');
});

test('a tool call carrying _meta is accepted', async t => {
  const client = mcpClient(['ask']);
  t.after(() => client.close());
  await client.initialize();
  const result = (await client.request('tools/call', { name: 'ask_choice', arguments: pool, _meta: { progressToken: 7 } }).response).result;
  assert.equal(result.structuredContent.status, 'ask_in_chat', JSON.stringify(result.structuredContent));
});

test('bad questions are refused before any card is sent', async t => {
  for (const args of [{ ...pool, recommended: 'NOT / LISTED' }, { ...pool, options: ['MU / USDC', OTHER] }]) {
    const { client, result } = await asked(t, { capabilities: { elicitation: {} }, args });
    assert.equal(result.structuredContent.error.code, 'INPUT_INVALID');
    assert.equal(client.serverRequests.length, 0);
  }
});

test('cancelling the tool call withdraws the open card and the server exits cleanly', async t => {
  const client = mcpClient(['ask'], {}, { onRequest: () => undefined });
  t.after(() => client.close());
  await client.initialize({ elicitation: {} });
  const call = client.request('tools/call', { name: 'ask_choice', arguments: pool });
  await until(() => client.serverRequests.length === 1, 'the card');
  client.send({ method: 'notifications/cancelled', params: { requestId: call.id, reason: 'person moved on' } });
  const result = (await call.response).result;
  assert.equal(result.structuredContent.error.code, 'CANCELLED');
  await until(() => client.notifications.length === 1, 'the withdrawal');
  assert.deepEqual(client.notifications[0].params.requestId, client.serverRequests[0].id);
  assert.equal((await client.close()).code, 0);
});

test('an unanswered card times out and is withdrawn', async () => {
  const sent = [];
  const peer = {
    protocolVersion: '2025-11-25', capabilities: { elicitation: { form: {} } },
    request: (method, params, { signal }) => new Promise((resolve, reject) => {
      sent.push(method);
      signal.addEventListener('abort', () => reject(Object.assign(new Error('withdrawn'), { code: 'CANCELLED' })), { once: true });
    }),
  };
  const result = await askChoice(pool, { peer, timeout: 30 });
  assert.deepEqual(sent, ['elicitation/create']);
  assert.equal(result.status, 'timed_out');
});
