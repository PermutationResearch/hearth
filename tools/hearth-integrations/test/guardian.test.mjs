import test from 'node:test';
import assert from 'node:assert/strict';
import { checkRequest } from '../src/guardian.mjs';

test('Guardian refuses POST before dispatch', () => {
  assert.throws(() => checkRequest('http://127.0.0.1:9123/search', 'POST', ['http://127.0.0.1:9123']), { code: 'METHOD_DENIED' });
});
test('Guardian refuses unapproved exact origins', () => {
  assert.throws(() => checkRequest('http://127.0.0.1:9124/search', 'GET', ['http://127.0.0.1:9123']), { code: 'ORIGIN_DENIED' });
});

const { checkPlan, validateData, navigationUrl } = await import('../src/guardian.mjs');
const { planFor } = await import('./helpers.mjs');
const origin = 'http://127.0.0.1:9123';
test('Guardian accepts bounded parameterized plan and encodes input as URL data', () => {
  const plan = checkPlan(planFor(origin));
  const query = 'x&admin=true/$(touch /tmp/no)';
  const url = new URL(navigationUrl(plan.actions[0].url, { query }, plan.origins));
  assert.equal(url.searchParams.get('q'), query);
  assert.equal(url.searchParams.size, 1);
  validateData(plan.inputSchema, { query });
  assert.throws(() => validateData(plan.inputSchema, { query, extra: 'x' }), { code: 'INPUT_INVALID' });
});
test('Guardian refuses unknown model code, arbitrary JS/CSS selectors, invalid bindings and origins', () => {
  for (const mutate of [
    plan => { plan.code = 'eval(input)'; },
    plan => { plan.actions[1].selector = { css: '#result' }; },
    plan => { plan.actions[1] = { kind: 'evaluate', script: 'alert(1)' }; },
    plan => { plan.actions[0].url.query.q = { input: 'missing' }; },
    plan => { plan.actions[0].url.query.q = { input: ['query'] }; },
    plan => { plan.actions[1].field = ['rows']; },
    plan => { plan.actions[0].url.path = '//evil.example/path'; },
    plan => { plan.inputSchema.properties.query.pattern = '.*'; },
    plan => { plan.actions[1].maxItems = 100; },
  ]) {
    const plan = planFor(origin); mutate(plan);
    assert.throws(() => checkPlan(plan), { code: 'PLAN_INVALID' });
  }
});


test('Guardian limits empty-state selectors to zero-permitting array extraction', () => {
  const plan = planFor(origin);
  plan.actions[1].emptySelector = { testId: 'empty-results' };
  checkPlan(plan);
  for (const mutate of [
    candidate => { candidate.outputSchema.properties.rows.minItems = 1; },
    candidate => { candidate.actions[1].emptySelector = { css: '#empty' }; },
    candidate => {
      candidate.outputSchema.properties.rows = { type: 'string', maxLength: 200 };
      delete candidate.actions[1].maxItems;
    },
  ]) {
    const candidate = structuredClone(plan); mutate(candidate);
    assert.throws(() => checkPlan(candidate), { code: 'PLAN_INVALID' });
  }
});
