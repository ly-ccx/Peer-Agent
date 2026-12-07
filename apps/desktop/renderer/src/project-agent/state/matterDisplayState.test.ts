import assert from 'node:assert/strict';
import test from 'node:test';
import { deriveMatterDisplayState, type MatterDisplayInput } from './matterDisplayState.ts';

const matter = (extra: Partial<MatterDisplayInput> = {}): MatterDisplayInput => ({
  status: 'pending', needsYou: false, ...extra,
});

test('one display state covers the honest matrix', () => {
  assert.equal(deriveMatterDisplayState(matter({ needsYou: true, status: 'in_progress' })), 'attention');
  assert.equal(deriveMatterDisplayState(matter({
    pendingDecision: true,
  })), 'attention');
  assert.equal(deriveMatterDisplayState(matter({
    needsYouDecision: { requestId: 'ask-1', settledAt: null },
  })), 'attention');
  assert.equal(deriveMatterDisplayState(matter({
    needsYouDecision: { requestId: 'ask-1', answerReceiptId: 'receipt-1' },
  })), 'idle');
  assert.equal(deriveMatterDisplayState(matter({ status: 'in_progress' })), 'running');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runCount: 1, latestRunHostStatus: 'result_ready',
  })), 'review');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runs: [{ hostStatus: 'result_ready' }, { hostStatus: 'failed' }],
  })), 'review');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runCount: 2, latestRunHostStatus: 'failed',
  })), 'blocked');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runs: [{ hostStatus: 'verification_failed' }],
  })), 'blocked');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runs: [{ state: 'blocked' }, { hostStatus: 'failed' }],
  })), 'blocked');
  assert.equal(deriveMatterDisplayState(matter({ status: 'waiting' })), 'waiting');
  assert.equal(deriveMatterDisplayState(matter({ status: 'pending' })), 'idle');
  assert.equal(deriveMatterDisplayState(matter({ status: 'pending', runCount: 0 })), 'idle');
  assert.equal(deriveMatterDisplayState(matter({ status: 'delivered', needsYou: true })), 'delivered');
  assert.equal(deriveMatterDisplayState(matter({ status: 'cancelled', runCount: 3, latestRunHostStatus: 'result_ready' })), 'cancelled');
  assert.equal(deriveMatterDisplayState(matter({
    status: 'pending', runCount: 1, latestRunHostStatus: 'running',
  })), 'running');
});
