import assert from 'node:assert/strict';
import test from 'node:test';

import { createDataIpcRegistrations } from './register-data-ipc.mjs';

function requiredPorts(appendMessage) {
  const noop = () => null;
  return {
    list: noop,
    listByWorkspace: noop,
    search: noop,
    create: noop,
    get: noop,
    updateTitle: noop,
    updateMode: noop,
    updateFastMode: noop,
    updatePreferredExecutionIsolation: noop,
    updateAutomationCreateContext: noop,
    updateModelEffort: noop,
    appendMessage,
    updateLastMessage: noop,
    replaceMessages: noop,
    archive: noop,
    restore: noop,
    pin: noop,
    unpin: noop,
    reorderPinned: noop,
    autoArchive: noop,
    remove: noop,
    addUsage: noop,
  };
}

test('classic append IPC forwards payload to Rust Core port without synthesizing a messages array', async () => {
  const calls = [];
  const handlers = new Map();
  for (const descriptor of createDataIpcRegistrations({
    conversations: requiredPorts(async (payload) => {
      calls.push(payload);
      return { id: payload.id, messageCount: 2, contentRevision: 2 };
    }),
    promptSnapshots: {
      list: () => [],
      get: () => null,
      listContextEpochs: () => [],
      listContextEpochEvents: () => [],
      getContextEpochChain: () => null,
    },
    runtime: { list: () => ({}), probe: () => ({}) },
    usage: {
      snapshot: () => ({}),
      stats: () => ({}),
      daily: () => [],
      day: () => ({}),
      cacheHitRate: () => ({}),
    },
  })) {
    descriptor.register({
      handle(channel, listener) {
        handlers.set(channel, listener);
      },
    });
  }

  const result = await handlers.get('conversations:append-message')({}, {
    id: 'conv-1',
    message: { id: 'next', role: 'user', content: 'continue' },
  });

  assert.equal(calls.length, 1);
  assert.deepEqual(calls[0], {
    id: 'conv-1',
    message: { id: 'next', role: 'user', content: 'continue' },
  });
  assert.equal(Object.hasOwn(result, 'messages'), false);
  assert.equal(result.messageCount, 2);
  assert.equal(result.contentRevision, 2);
});
