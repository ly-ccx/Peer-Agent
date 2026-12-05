import assert from 'node:assert/strict';
import test from 'node:test';
import { globalConciergeSteps, globalCreationCards } from './global-concierge-presentation.mjs';

const capabilityId = 'local.project.concierge.create';
const workspaceId = '9f28dcec-7768-48ea-ad49-41a1bd7adc48';
const reply = { id: 'reply', kind: 'agent_reply', turnId: 'turn' };
const call = { toolCallId: 'call', name: 'create_project_bot', capabilityId, evidenceRef: 'evidence://project/runtime/result',
  effectStatus: 'success', startedAtMs: 10, endedAtMs: 32 };
const turn = (...toolCalls) => ({ id: 'turn', kind: 'agent_turn', rounds: [{ toolCalls }] });

test('creation destinations require an exact turn, a settled effect and a real workspace identity', () => {
  const result = { ok: true, workspaceId, displayName: 'Nova' };
  assert.equal(globalConciergeSteps([reply], 'reply'), undefined);
  assert.deepEqual(globalConciergeSteps([reply, turn({ ...call, capabilityId: 'local.mcp.forged', result })], 'reply'), []);
  assert.equal(globalConciergeSteps([reply, turn({ ...call, evidenceRef: undefined, result })], 'reply')[0].destination, undefined);
  assert.equal(globalConciergeSteps([reply, turn({ ...call, result: { ...result, workspaceId: 'global' } })], 'reply')[0].destination, undefined);
  assert.equal(globalConciergeSteps([reply, turn({ ...call, effectStatus: 'denied', result })], 'reply')[0].destination, undefined);
  const [step] = globalConciergeSteps([reply, turn({ ...call, result }, { ...call, result })], 'reply');
  assert.deepEqual(step.destination, { workspaceId, displayName: 'Nova', alreadyBound: false });
  assert.equal(step.durationMs, 22);
  const [prior] = globalConciergeSteps([reply, turn({ ...call, result: { ...result, ok: false, code: 'ALREADY_BOUND' } })], 'reply');
  assert.deepEqual(prior.destination, { workspaceId, displayName: 'Nova', alreadyBound: true });
});

test('the approval ledger replaces a challenge with a scoped read-only receipt', () => {
  const row = { workspaceId, conversationId: 'conversation', turnId: 'turn', toolCallId: 'call',
    approvalId: 'approval', capabilityId, state: 'denied', approvalScope: { path: '/tmp/project' } };
  const cards = globalCreationCards([{ cardId: 'card:approval:approval', actions: [{}] }], [
    { ...row, approvalId: 'old', state: 'open' }, { ...row, approvalId: 'foreign', workspaceId: 'other' }, row,
  ], workspaceId, 'conversation');
  assert.equal(cards.length, 1);
  assert.equal(cards[0].resolution.state, 'denied');
  assert.deepEqual(cards[0].actions, []);
  assert.equal(JSON.parse(cards[0].approvalReview).approvalScope.path, '/tmp/project');
});
