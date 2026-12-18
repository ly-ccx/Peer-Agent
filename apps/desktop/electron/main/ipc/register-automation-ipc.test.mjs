import assert from 'node:assert/strict';
import test from 'node:test';
import { createAutomationIpcRegistrations } from './register-automation-ipc.mjs';

test('Automation IPC has one owner and delegates every governed command', async () => {
  const calls = [];
  const port = (name) => async (payload) => { calls.push([name, payload]); return name; };
  const [registration] = createAutomationIpcRegistrations({ automations: {
    bootstrap: port('bootstrap'), list: port('list'), get: port('get'), create: port('create'),
    update: port('update'), listRuns: port('listRuns'), getRun: port('getRun'), runNow: port('runNow'),
    retryRun: port('retryRun'), cancelRun: port('cancelRun'), setRuntimePaused: port('setRuntimePaused'),
  }, proposals: {
    act: port('actOnProposal'),
  } });
  assert.equal(registration.owner, 'automations-ipc');
  const handlers = new Map();
  registration.register({ handle: (channel, handler) => handlers.set(channel, handler) });
  const expected = [
    'automations:bootstrap', 'automations:list', 'automations:get', 'automations:create',
    'automations:update', 'automations:runs:list', 'automations:runs:get', 'automations:run-now',
    'automations:runs:retry', 'automations:runs:cancel', 'automations:runtime:set-paused',
    'automations:proposal:act',
  ];
  assert.deepEqual([...handlers.keys()], expected);
  const payload = { id: 'x' };
  await handlers.get('automations:bootstrap')({});
  for (const channel of expected.slice(1)) await handlers.get(channel)({}, payload);
  assert.deepEqual(calls.map(([name]) => name), [
    'bootstrap', 'list', 'get', 'create', 'update', 'listRuns', 'getRun', 'runNow',
    'retryRun', 'cancelRun', 'setRuntimePaused', 'actOnProposal',
  ]);
});

test('proposal action crosses the Automation IPC owner verbatim to Rust Core port', async () => {
  const received = [];
  const proposals = {
    async act(request) {
      received.push(request);
      return {
        ok: true,
        proposal: { proposalId: request.proposalId, status: 'created' },
        receipt: { automationId: 'automation-through-rust-core' },
        replayed: received.length > 1,
      };
    },
  };
  const automations = {
    bootstrap() {}, list() {}, get() {}, create() {}, update() {}, listRuns() {}, getRun() {},
    runNow() {}, retryRun() {}, cancelRun() {}, setRuntimePaused() {},
  };
  const [registration] = createAutomationIpcRegistrations({ automations, proposals });
  const handlers = new Map();
  registration.register({ handle: (channel, handler) => handlers.set(channel, handler) });
  const request = {
    conversationId: 'conversation-1',
    proposalId: 'proposal-through-ipc',
    fingerprint: 'fp-1',
    action: 'confirm',
  };
  const first = await handlers.get('automations:proposal:act')({}, request);
  const replay = await handlers.get('automations:proposal:act')({}, request);
  assert.equal(received.length, 2);
  assert.deepEqual(received[0], request);
  assert.equal(first.proposal.status, 'created');
  assert.equal(first.receipt.automationId, 'automation-through-rust-core');
  assert.equal(replay.replayed, true);
});

test('Automation IPC rejects incomplete application ports', () => {
  assert.throws(() => createAutomationIpcRegistrations({ automations: {} }), /automations\.bootstrap/);
});
