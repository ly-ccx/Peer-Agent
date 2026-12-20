import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

function setup() {
  const ipc = new EventEmitter();
  let api;
  vm.runInNewContext(readFileSync(new URL('./preload.cjs', import.meta.url), 'utf8'), {
    require: () => ({
      ipcRenderer: ipc,
      contextBridge: { exposeInMainWorld: (_, exposed) => { api = exposed; } },
    }),
  });
  return { ipc, api };
}

test('twenty project observers share a native listener and release it on last unsubscribe', () => {
  const { ipc, api } = setup();
  const channel = 'project-agent:changed';
  const calls = [];
  const receive = (...args) => calls.push(args);
  const stops = Array.from({ length: 20 }, () => api.onProjectAgentChanged(receive));
  const stopActivity = api.onProjectAgentActivity(receive);
  assert.equal(ipc.listenerCount(channel), 1);
  const payload = { workspaceIds: ['a'] };
  ipc.emit(channel, { sender: 'private' }, payload);
  assert.deepEqual(calls, Array(20).fill([payload]));
  for (const stop of stops.slice(1)) { stop(); stop(); }
  ipc.emit(channel, {}, payload);
  assert.equal(calls.length, 21);
  stops[0]();
  assert.equal(ipc.listenerCount(channel), 0);
  assert.equal(ipc.listenerCount('project-agent:activity'), 1);
  stopActivity();
  assert.equal(ipc.listenerCount('project-agent:activity'), 0);
  const again = api.onProjectAgentChanged(receive);
  stops[0]();
  assert.equal(ipc.listenerCount(channel), 1);
  again();
  assert.equal(ipc.listenerCount(channel), 0);
});

test('subscriptions changed during dispatch take effect on the next emission', () => {
  const { ipc, api } = setup();
  const channel = 'project-agent:conversation-changed';
  const seen = [];
  let stopNew;
  const stopFirst = api.onProjectAgentConversationChanged(() => {
    stopSecond();
    stopNew = api.onProjectAgentConversationChanged(() => seen.push('new'));
  });
  const stopSecond = api.onProjectAgentConversationChanged(() => seen.push('old'));
  ipc.emit(channel, {}, {});
  assert.deepEqual(seen, ['old']);
  stopFirst();
  ipc.emit(channel, {}, {});
  assert.deepEqual(seen, ['old', 'new']);
  stopNew();
  assert.equal(ipc.listenerCount(channel), 0);
});
