// UI-only API fixtures; no real provider or wallet.
export async function openSessionPanel(page, panel) {
  const controls = page.getByRole('region', { name: 'Hearth session controls', exact: true });
  const name = panel === 'wallet' ? 'Wallet & payments' : 'Appearance';
  const region = controls.getByRole('region', { name, exact: true });
  if (await region.isVisible()) return region;

  await controls.waitFor();
  const direct = controls.getByRole('button', { name: panel === 'wallet' ? 'Wallet' : name, exact: true });
  if (await direct.isVisible()) {
    await direct.click();
  } else {
    const details = controls.getByRole('region', { name: 'Session details', exact: true });
    if (!(await details.isVisible())) {
      await controls.getByRole('button', { name: 'Session details', exact: true }).click();
    }
    await details.getByRole('button', { name: name + '…', exact: true }).click();
  }
  await region.waitFor();
  return region;
}

const thread = {
  id: 'th1', team_id: 't', machine_id: 'm', started_by: 'u1', title: 'Research workspace',
  model: 'chat', provider: 'builtin', mode: 'ask', state: 'idle', token_budget: null, tokens_used: 1200,
  created_at_unix: 1800000000, updated_at_unix: 1800000000, workdir: '/workspace', verify: null,
  last_seq: 2, requires_workspace_migration: false, requires_verify_review: false,
  team: 'acme', machine: 'dev', parent_thread_id: null, depth: 0, routine_id: null,
  routine_name: null, teammate_id: null, teammate_handle: null, preamble: null,
};
// The control plane's full machine read shape (src/machines/response.ts,
// tests/contractFixtures.ts). A short fixture is rejected at runtime, which
// silently turns these harness scenes into an error state.
const machine = {
  id: 'm', team_id: 't', name: 'dev', host_id: 'h1', host_machine_name: 'dev', image: 'ubuntu',
  vcpus: 2, mem_mib: 2048, disk_gib: 10, state: 'running', last_stop: null, guest_ip: null,
  guest_host_key: null, idle_stop_minutes: 30, cloned_from: null, my_role: 'owner', can_share: true,
};
const me = { user: { id: 'u1', email: 'alice@example.test', display_name: 'Alice', instance_admin: false, issuer: 'https://idp.test' }, teams: [{ slug: 'acme', name: 'Acme', role: 'owner' }], login: 'alice' };
const events = [
  { seq: 1, at_unix: 1, actor_kind: 'user', actor_user: 'u1', kind: 'user.message', payload: { text: 'Compare these research results.' } },
  { seq: 2, at_unix: 2, actor_kind: 'agent', actor_user: null, kind: 'assistant.message', payload: { text: 'The workspace is ready. Switch interface layouts while keeping this conversation and your draft.\n\n| Measure | Result |\n| --- | --- |\n| Sources | 12 |\n| Reports | 3 |' } },
];
export { thread, machine, me, events };
