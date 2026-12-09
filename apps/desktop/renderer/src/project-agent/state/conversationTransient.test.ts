import assert from 'node:assert/strict';
import test from 'node:test';
import {
  createTransientRefresh,
  transientAvailability,
  transientPendingAvailability,
} from './conversationTransient.ts';

test('availability classifies rebuilding and version changes, and a bare queue code stays visible', () => {
  assert.equal(transientAvailability({ ok: false, code: 'INTERACTION_MODEL_REBUILDING', availability: 'rebuilding' }), 'rebuilding');
  assert.equal(transientAvailability({ ok: false, code: 'BACKGROUND_VERSION_CHANGED' }), 'version_changed');
  assert.equal(transientAvailability({ ok: false, code: 'VERSION_CHANGED', availability: 'version_changed' }), 'version_changed');
  assert.equal(transientAvailability({ ok: false, code: 'HISTORY_CORRUPT', availability: 'damaged' }), null);
  assert.equal(transientAvailability({ ok: true }), null);
  assert.equal(transientPendingAvailability({
    pendingInputsAvailability: 'rebuilding', pendingInputsErrorCode: 'INPUT_QUEUE_UNAVAILABLE',
  }), 'rebuilding');
  assert.equal(transientPendingAvailability({ pendingInputsErrorCode: 'BACKGROUND_VERSION_CHANGED' }), 'version_changed');
  assert.equal(transientPendingAvailability({ pendingInputsErrorCode: 'INPUT_QUEUE_UNAVAILABLE' }), null);
  assert.equal(transientPendingAvailability({ pendingInputsErrorCode: 'CORRUPT_INPUT_CURSOR' }), null);
});

test('silent retries use the backoff and the seventh failure is exhausted', () => {
  const delays: number[] = [];
  let exhausted = 0;
  let retries = 0;
  const pending: Array<() => void> = [];
  const refresh = createTransientRefresh({
    schedule: (ms, run) => {
      delays.push(ms);
      pending.push(run);
      return () => { pending.length = 0; };
    },
    onExhausted: () => { exhausted += 1; },
    onRetry: () => { retries += 1; },
  });
  for (let attempt = 0; attempt < 6; attempt++) assert.equal(refresh.note('messages'), false);
  assert.deepEqual(delays, [120, 250, 500, 1000, 1500, 2000]);
  pending.pop()?.();
  assert.equal(retries, 1);
  assert.equal(refresh.note('messages'), true);
  assert.equal(exhausted, 1);
  assert.equal(delays.length, 6);
  refresh.reset();
  assert.equal(refresh.note('queue'), false);
  assert.equal(delays.at(-1), 120);
});
