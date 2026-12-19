import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { createFrameCoalescer, createLeadingFrameBatch } from './frameCoalescer.ts';

function harness() {
  let nextId = 1;
  const callbacks = new Map<number, () => void>();
  const coalescer = createFrameCoalescer({
    request(callback) {
      const id = nextId++;
      callbacks.set(id, callback);
      return id;
    },
    cancel(id) {
      callbacks.delete(id);
    },
  });
  return { coalescer, callbacks };
}

describe('frame coalescer', () => {
  it('queues one frame and flushes only the latest high-frequency event', () => {
    const { coalescer, callbacks } = harness();
    const flushed: number[] = [];

    coalescer.request(() => flushed.push(1));
    coalescer.request(() => flushed.push(2));
    coalescer.request(() => flushed.push(3));

    assert.equal(callbacks.size, 1);
    callbacks.values().next().value?.();
    assert.deepEqual(flushed, [3]);
  });

  it('cancels queued work during teardown', () => {
    const { coalescer, callbacks } = harness();
    coalescer.request(() => assert.fail('cancelled callback ran'));

    coalescer.cancel();

    assert.equal(callbacks.size, 0);
  });

  it('flush runs the queued callback synchronously and cancels the scheduled frame', () => {
    const { coalescer, callbacks } = harness();
    const flushed: number[] = [];

    coalescer.request(() => flushed.push(1));
    assert.equal(callbacks.size, 1);
    assert.deepEqual(flushed, []);

    coalescer.flush();

    assert.deepEqual(flushed, [1]);
    // 帧已被取消，不应再触发第二次。
    assert.equal(callbacks.size, 0);
  });

  it('flush is a no-op when nothing is queued', () => {
    const { coalescer } = harness();
    assert.doesNotThrow(() => coalescer.flush());
  });
});

function batchHarness() {
  let now = 0;
  let nextId = 1;
  const callbacks = new Map<number, () => void>();
  const commits: number[] = [];
  const batch = createLeadingFrameBatch<number>({
    now: () => now,
    scheduler: {
      request(callback) {
        const id = nextId++;
        callbacks.set(id, callback);
        return id;
      },
      cancel(id) {
        callbacks.delete(id);
      },
    },
    isImmediate: (value) => value < 0,
    commit: (value) => commits.push(value),
  });
  return {
    batch,
    commits,
    callbacks,
    setNow(value: number) { now = value; },
    flush() {
      const pending = [...callbacks.entries()];
      callbacks.clear();
      pending.forEach(([, callback]) => callback());
    },
  };
}

describe('leading frame batch', () => {
  it('commits the first snapshot immediately and keeps only the latest snapshot in the frame', () => {
    const { batch, commits, callbacks, flush } = batchHarness();
    for (let value = 1; value <= 320; value += 1) batch.push(value);
    assert.deepEqual(commits, [1]);
    assert.equal(callbacks.size, 1);
    flush();
    assert.deepEqual(commits, [1, 320]);
    assert.equal(callbacks.size, 0);
  });

  it('commits again immediately once a frame gap has elapsed', () => {
    const { batch, commits, setNow } = batchHarness();
    batch.push(1);
    setNow(20);
    batch.push(2);
    assert.deepEqual(commits, [1, 2]);
  });

  it('flushes a terminal snapshot immediately and drops the pending frame', () => {
    const { batch, commits, callbacks } = batchHarness();
    batch.push(1);
    batch.push(2);
    batch.push(-9);
    assert.deepEqual(commits, [1, -9]);
    assert.equal(callbacks.size, 0);
  });

  it('drops a pending snapshot when the session goes away', () => {
    const { batch, commits, callbacks, flush } = batchHarness();
    batch.push(1);
    batch.push(2);
    batch.cancel();
    flush();
    batch.push(3);
    assert.deepEqual(commits, [1]);
    assert.equal(callbacks.size, 0);
  });
});
