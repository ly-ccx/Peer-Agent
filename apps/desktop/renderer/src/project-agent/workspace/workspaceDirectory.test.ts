import assert from 'node:assert/strict';
import test from 'node:test';
import type { PresenceChanged, PresenceSnapshot } from '@peer-agent/protocol';
import { startPresenceSync, type PresenceSyncState } from './presenceSync.ts';

function makeSnapshot(id: string, state: PresenceSnapshot['state'] = 'idle', revision = 1): PresenceSnapshot {
  return {
    entityId: id,
    entityKind: 'bot',
    state,
    activitySummary: state === 'working' ? 'Working' : 'Idle',
    activeMatterCount: state === 'working' ? 1 : 0,
    pendingApprovalCount: 0,
    activeRunCount: state === 'working' ? 1 : 0,
    updatedAt: '2026-12-19T00:00:00.000Z',
    revision,
  };
}

test('startPresenceSync coalesces a 200-bot presence.changed burst into single-flight reads', async () => {
  const listeners = new Set<(update: PresenceChanged) => void>();
  const calls: Array<{ entityIds?: string[] }> = [];
  let inFlight = 0;
  let maxConcurrent = 0;
  let releaseFirst = () => {};
  let latest: PresenceSyncState = {};

  const all200 = Array.from({ length: 200 }, (_, i) => makeSnapshot(`bot-${i}`, 'idle', 1));

  const stop = startPresenceSync({
    coalesceMs: 10,
    subscribe(cb) {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    onState(state) {
      latest = state;
    },
    async fetchSnapshot(params) {
      calls.push(params);
      inFlight++;
      maxConcurrent = Math.max(maxConcurrent, inFlight);
      if (calls.length === 1) {
        await new Promise<void>((resolve) => {
          releaseFirst = resolve;
        });
      }
      inFlight--;
      return { ok: true, serverGeneration: 'gen-1', snapshots: all200 };
    },
  });

  // Fire 200 simultaneous presence.changed events while the initial snapshot is still in flight.
  for (let i = 0; i < 200; i++) {
    for (const cb of listeners) {
      cb({
        serverGeneration: 'gen-1',
        entityId: `bot-${i}`,
        entityKind: 'bot',
        revision: 2,
        state: 'idle',
      });
    }
  }

  assert.equal(calls.length, 1, 'must not spawn concurrent IPC calls while initial read is in flight');
  assert.equal(maxConcurrent, 1);

  releaseFirst();
  await new Promise((resolve) => setTimeout(resolve, 60));

  assert.equal(maxConcurrent, 1, 'concurrency must remain strictly single-flight');
  assert.ok(calls.length <= 2, `200-bot burst must collapse to at most 2 reads, got ${calls.length}`);
  assert.equal(latest.data?.size, 200);
  assert.equal(latest.error, undefined);
  stop();
});

test('startPresenceSync performs incremental entityIds refresh and full refresh on serverGeneration change', async () => {
  const listeners = new Set<(update: PresenceChanged) => void>();
  const calls: Array<{ entityIds?: string[] }> = [];
  let latest: PresenceSyncState = {};
  let serverGen = 'gen-1';

  const snapshots = new Map<string, PresenceSnapshot>([
    ['bot-1', makeSnapshot('bot-1', 'idle', 1)],
    ['bot-2', makeSnapshot('bot-2', 'idle', 1)],
    ['bot-3', makeSnapshot('bot-3', 'idle', 1)],
  ]);

  const stop = startPresenceSync({
    coalesceMs: 10,
    subscribe(cb) {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    onState(state) {
      latest = state;
    },
    async fetchSnapshot(params) {
      calls.push(params);
      if (!params.entityIds) {
        return { ok: true, serverGeneration: serverGen, snapshots: [...snapshots.values()] };
      }
      const subset = params.entityIds
        .map((id) => snapshots.get(id))
        .filter((item): item is PresenceSnapshot => Boolean(item));
      return { ok: true, serverGeneration: serverGen, snapshots: subset };
    },
  });

  await new Promise((resolve) => setTimeout(resolve, 30));
  assert.equal(calls.length, 1);
  assert.deepEqual(calls[0], {});
  assert.equal(latest.data?.size, 3);

  // Single bot transition + another bot removed -> coalesced into one incremental entityIds call.
  snapshots.set('bot-2', makeSnapshot('bot-2', 'working', 2));
  snapshots.delete('bot-3');
  for (const cb of listeners) {
    cb({ serverGeneration: 'gen-1', entityId: 'bot-2', entityKind: 'bot', revision: 2, state: 'working' });
    cb({ serverGeneration: 'gen-1', entityId: 'bot-3', entityKind: 'bot', revision: 3, state: 'idle' });
  }

  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.equal(calls.length, 2);
  assert.deepEqual(calls[1].entityIds?.slice().sort(), ['bot-2', 'bot-3']);
  assert.equal(latest.data?.get('bot:bot-1')?.state, 'idle');
  assert.equal(latest.data?.get('bot:bot-2')?.state, 'working');
  assert.equal(latest.data?.has('bot:bot-3'), false, 'revoked bot must be pruned from map');

  // Server restart changes serverGeneration -> forces full snapshot reload.
  serverGen = 'gen-2';
  snapshots.set('bot-4', makeSnapshot('bot-4', 'needs_you', 1));
  for (const cb of listeners) {
    cb({ serverGeneration: 'gen-2', entityId: 'bot-4', entityKind: 'bot', revision: 1, state: 'needs_you' });
  }

  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.equal(calls.length, 3);
  assert.deepEqual(calls[2], {});
  assert.equal(latest.data?.get('bot:bot-4')?.state, 'needs_you');
  stop();
});
