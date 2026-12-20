import assert from 'node:assert/strict';
import test from 'node:test';
import type { BotBusApi, BotBusNotice, BotBusResult, HostLeaseSnapshot } from '@peer-agent/protocol';
import { createBotBusState } from './botBusState.ts';

function fixture() {
  let notice: ((event: BotBusNotice) => void) | undefined;
  const reads: ((snapshot: BotBusResult<HostLeaseSnapshot>) => void)[] = [];
  const writes: ((snapshot: BotBusResult<{ mutes: readonly string[] }>) => void)[] = [];
  function unsupported(): Promise<never> { throw new Error('unexpected RPC'); }
  const api: BotBusApi = {
    list: () => new Promise(resolve => { reads.push(resolve); }),
    trace: unsupported, message: unsupported, delivery: unsupported, forceRelease: unsupported,
    setMute: () => new Promise(resolve => { writes.push(resolve); }),
    onChange: listener => { notice = listener; return () => { notice = undefined; }; },
  };
  return { store: createBotBusState(api), reads, writes, send: (event: BotBusNotice) => notice?.(event) };
}
const tick = () => new Promise<void>(resolve => setImmediate(resolve));
const snapshot = (seq: number, mutes: readonly string[] = []) => ({ ok: true, leases: [], seq, mutes } as const);

test('shared initial snapshot, quiet passive traffic, and incremental trace signal', async () => {
  const { store, reads, send } = fixture();
  let renders = 0;
  let events = 0;
  const release = store.subscribe(() => { renders++; });
  const releaseOther = store.subscribe(() => {});
  const releaseTrace = store.subscribeTrace(() => { events++; });
  assert.equal(reads.length, 1);
  reads.shift()!(snapshot(7));
  await tick();
  send({ type: 'change', seq: 8, snapshot: false });
  assert.equal(events, 1);
  assert.equal(renders, 1);
  assert.equal(reads.length, 0);
  send({ type: 'change', seq: 9, snapshot: true });
  reads.shift()!(snapshot(9, ['*']));
  await tick();
  assert.deepEqual(store.getSnapshot().snapshot?.mutes, ['*']);
  release();
  releaseOther();
  releaseTrace();
  send({ type: 'change', seq: 10, snapshot: true });
  assert.equal(reads.length, 0);
});

test('mute waits for Core and ignores an older snapshot that races the write', async () => {
  const { store, reads, writes, send } = fixture();
  const release = store.subscribe(() => {});
  reads.shift()!(snapshot(1));
  await tick();
  send({ type: 'change', seq: 2, snapshot: true });
  const operation = store.setMute(undefined, true);
  assert.deepEqual(store.getSnapshot().snapshot?.mutes, []);
  assert.equal(store.getSnapshot().savingMute, true);
  writes.shift()!({ ok: true, mutes: ['*'] });
  await operation;
  assert.deepEqual(store.getSnapshot().snapshot?.mutes, ['*']);
  reads.shift()!(snapshot(2));
  await tick();
  assert.deepEqual(store.getSnapshot().snapshot?.mutes, ['*']);
  reads.shift()!(snapshot(3, ['*']));
  await tick();
  assert.equal(store.getSnapshot().snapshot?.seq, 3);
  release();
});

test('disconnect keeps the last snapshot and rejects a late response before resynchronizing', async () => {
  const { store, reads, send } = fixture();
  const release = store.subscribe(() => {});
  reads.shift()!(snapshot(25, ['*']));
  await tick();
  send({ type: 'change', seq: 26, snapshot: true });
  send({ type: 'disconnected' });
  reads.shift()!(snapshot(26));
  await tick();
  assert.equal(store.getSnapshot().error, 'CORE_DISCONNECTED');
  assert.equal(store.getSnapshot().snapshot?.seq, 25);
  send({ type: 'ready' });
  reads.shift()!(snapshot(28));
  await tick();
  assert.equal(store.getSnapshot().error, null);
  assert.equal(store.getSnapshot().snapshot?.seq, 28);
  release();
});
