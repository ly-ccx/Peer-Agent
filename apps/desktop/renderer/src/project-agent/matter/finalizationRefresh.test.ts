import assert from 'node:assert/strict';
import test from 'node:test';
import { finalizationRefresh } from './finalizationRefresh.ts';

test('queued detail reads once after the deadline and cleans up on transition and unmount', t => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1000 });
  const page = Object.assign(new EventTarget(), { hidden: true });
  let reads = 0;
  const refresh = finalizationRefresh(() => { reads++; }, page);
  const queued = { kind: 'queued', attempts: 1, nextAttemptAt: 16000, sessionId: 's', followUpEpoch: 0,
    resultRevision: 'rev', outboxId: 179, manualRetries: 1 } as const;
  const reveal = () => page.dispatchEvent(new Event('visibilitychange'));
  refresh.update(queued);
  reveal();
  t.mock.timers.tick(16499);
  refresh.update({ ...queued });
  assert.equal(reads, 0);
  t.mock.timers.tick(1);
  assert.equal(reads, 1);
  t.mock.timers.tick(60000);
  assert.equal(reads, 1);
  page.hidden = false;
  reveal();
  assert.equal(reads, 2);
  refresh.update({ ...queued, nextAttemptAt: Date.now() + 1000 });
  refresh.update({ ...queued, kind: 'running' });
  t.mock.timers.tick(3000);
  assert.equal(reads, 2);
  reveal();
  assert.equal(reads, 3);
  refresh.update({ ...queued, kind: 'exhausted', lastErrorCode: 'model_timeout', lastAttemptAt: 1, canRetry: true });
  reveal();
  assert.equal(reads, 3);
  refresh.update({ ...queued, nextAttemptAt: Date.now() + 1000 });
  refresh.stop();
  reveal();
  t.mock.timers.tick(60000);
  assert.equal(reads, 3);
});
