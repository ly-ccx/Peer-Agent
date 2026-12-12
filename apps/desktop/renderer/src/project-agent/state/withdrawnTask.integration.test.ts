import assert from 'node:assert/strict';
import test from 'node:test';
import { readDrawerSession } from './drawerState.ts';
import { backgroundWork, indexBotWork } from './botWorkState.ts';

function withdrawnSnapshotFixture() {
  const base = {
    sessionId: 'sess-withdrawn-1',
    planId: 'plan-withdrawn-1',
    workspaceId: 'ws-1',
    title: 'Withdrawn task',
    kind: 'research',
    updatedAt: '2026-12-10T00:00:00.000Z',
  };
  const pending = [{ ...base, status: 'running' }];
  const withdrawn = [{
    ...base,
    status: 'cancelled',
    followUp: { inCurrentList: false, owner: 'none', reason: 'user_withdrawn', phase: 'settled', requiresReply: false },
    origin: {
      cancellation: {
        phase: 'completed',
        disposition: 'user_withdrawn',
        evidenceCalls: ['unknown-bash'],
      },
    },
  }];
  return { pending, withdrawn, recovered: withdrawn.map((row) => ({ ...row })) };
}

test('native cancellation and cold recovery remove the withdrawn task from the real consumer count', async () => {
  const snapshots = withdrawnSnapshotFixture();
  for (const raw of snapshots.pending) {
    const row = readDrawerSession(raw);
    assert.ok(row);
    assert.equal(backgroundWork(indexBotWork([row], true)).count, 1);
  }
  for (const raw of [...snapshots.withdrawn, ...snapshots.recovered]) {
    const row = readDrawerSession(raw);
    assert.ok(row);
    assert.equal(row.status, 'cancelled');
    assert.equal(row.followUp?.reason, 'user_withdrawn');
    assert.deepEqual(row.withdrawalUnknownCallIds, ['unknown-bash']);
    assert.equal(backgroundWork(indexBotWork([row], true)).count, 0);
  }
});
