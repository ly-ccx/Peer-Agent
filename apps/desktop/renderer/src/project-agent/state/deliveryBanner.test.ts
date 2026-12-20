import assert from 'node:assert/strict';
import test from 'node:test';
import { suppressExecutionFailureBanner } from './deliveryBanner.ts';

const card = (kind: string, resolvedState?: 'open' | 'resolved') => ({ kind, ...(resolvedState ? { resolvedState } : {}) });

test('an in-thread failure card hides only the duplicate execution banner', () => {
  const open = [{ cards: [card('agent_unavailable', 'open')] }];
  const blocker = { stage: 'execution', errorCode: 'INPUT_EXECUTION_FAILED' };
  assert.equal(suppressExecutionFailureBanner(blocker, open), true);
  assert.equal(suppressExecutionFailureBanner(blocker, [{ cards: [card('agent_stopped')] }]), true);
  assert.equal(suppressExecutionFailureBanner(blocker, [{ cards: [card('agent_unavailable', 'resolved')] }]), false);
  assert.equal(suppressExecutionFailureBanner(blocker, [{ cards: [] }]), false);
  assert.equal(suppressExecutionFailureBanner({ stage: 'lease', errorCode: 'LEASE_HELD_BY_OTHER' }, open), false);
  assert.equal(suppressExecutionFailureBanner({ stage: 'execution', errorCode: 'runtime_spawn_failed' }, open), false);
  assert.equal(suppressExecutionFailureBanner(null, open), false);
});

test('an in-thread failure card also hides duplicate model-stage blockers without hiding banners when no card is open', () => {
  const open = [{ cards: [card('agent_unavailable', 'open')] }];
  const modelBlocker = { stage: 'model', errorCode: 'MODEL_UNAVAILABLE' };
  assert.equal(suppressExecutionFailureBanner(modelBlocker, open), true);
  assert.equal(suppressExecutionFailureBanner(modelBlocker, [{ cards: [card('agent_stopped', 'open')] }]), true);
  assert.equal(suppressExecutionFailureBanner(modelBlocker, [{ cards: [card('agent_unavailable', 'resolved')] }]), false);
  assert.equal(suppressExecutionFailureBanner(modelBlocker, [{ cards: [] }]), false);
  assert.equal(suppressExecutionFailureBanner(modelBlocker, [{}]), false);
  assert.equal(suppressExecutionFailureBanner({ stage: 'queue', errorCode: 'CORRUPT_INPUT_QUEUE' }, open), false);
});
