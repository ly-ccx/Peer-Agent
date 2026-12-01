import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import type { MatterActivity, MatterList, MatterSummary } from '@peer-agent/protocol';

const moduleExports = {};
runInNewContext(ts.transpileModule(readFileSync(new URL('./matterState.ts', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText, { exports: moduleExports, require: () => ({}) });
const { createMatterOperationIds, mergeActivities, normalizeMatterList, matterRunKey } = moduleExports as typeof import('./matterState');

function row(matterId: string, number: number, status: MatterSummary['status'], needsYou = false): MatterSummary {
  return { matterId, number, status, needsYou, title: matterId, revision: 1, briefRevision: 1, waitReason: null,
    cancelReason: null, cancelSettling: false, lastEffectiveChangeAt: `2026-12-01T01:0${number}:00Z` };
}

test('Needs You owns the row, active sorts by Core time, terminal groups cannot mix', () => {
  const blocked = row('blocked', 1, 'waiting', true);
  const old = row('old', 2, 'pending');
  const recent = row('recent', 3, 'in_progress');
  const cancelled = row('cancelled', 4, 'cancelled');
  const delivered = row('delivered', 5, 'delivered');
  const input: MatterList = {
    needsYou: [blocked], active: [old, blocked, recent], cancelled: [cancelled],
    delivered: [blocked, cancelled, delivered], activeCount: 3, cancelledCount: 1,
    needsYouCursor: null, activeCursor: null, cancelledCursor: null, deliveredCursor: 'opaque',
  };
  const result = normalizeMatterList(input);
  assert.equal(result.needsYou.map(item => item.matterId).join(), 'blocked');
  assert.equal(result.active.map(item => item.matterId).join(), 'recent,old');
  assert.equal(result.delivered.map(item => item.matterId).join(), 'delivered');
  assert.equal(result.cancelled.map(item => item.matterId).join(), 'cancelled');
  assert.equal(result.deliveredCursor, 'opaque');
});

test('activity pages preserve sequence identity and retries keep the exact operation key', () => {
  const event = (seq: number, body: string): MatterActivity => ({ seq, body, activityId: String(seq), actorKind: 'host', kind: 'comment', payload: {}, createdAt: '' });
  const merged = mergeActivities([event(1, 'first'), event(2, 'old')], [event(3, 'third'), event(2, 'current')]);
  assert.equal(merged.map(item => item.body).join(), 'first,current,third');
  let id = 0;
  const operations = createMatterOperationIds(() => String(++id));
  assert.equal(operations.for({ requestId: 'ask', optionId: 'yes' }), '1');
  assert.equal(operations.for({ requestId: 'ask', optionId: 'yes' }), '1');
  assert.equal(operations.for({ requestId: 'ask', optionId: 'no' }), '2');
  operations.clear();
  assert.equal(operations.for({ requestId: 'ask', optionId: 'no' }), '3');
  assert.notEqual(matterRunKey({ sessionId: 'one', followUpEpoch: 0, role: 'worker', state: 'settled' }),
    matterRunKey({ sessionId: 'one', followUpEpoch: 1, role: 'worker', state: 'running' }));
});
