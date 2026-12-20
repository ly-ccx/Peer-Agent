import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { createCatalogIpcMain } from './catalog-ipc-main.mjs';
import { createSelectionIpcRegistrations } from './register-selection-ipc.mjs';
import { createTrustedWindowRegistry } from './trusted-window-registry.mjs';

function setup({ role = 'main', impl = {} } = {}) {
  const sender = new EventEmitter();
  sender.mainFrame = { url: 'https://app.local/index.html', parent: null };
  sender.getURL = () => sender.mainFrame.url;
  sender.setWindowOpenHandler = () => {};
  const windows = createTrustedWindowRegistry();
  windows.registerWindow({ window: { webContents: sender }, role, allowedLocations: [sender.mainFrame.url] });
  const handlers = new Map();
  const calls = [];
  const ipc = createCatalogIpcMain({
    ipcMain: { handle: (key, cb) => handlers.set(key, cb), on() {} },
    authorize: windows.authorize,
  });
  const selection = {
    quote: impl.quote ?? (async (payload) => { calls.push(['quote', payload]); return { ok: true, id: 'ref-1' }; }),
    createChild: impl.createChild ?? (async (payload) => { calls.push(['createChild', payload]); return { id: 'child-1' }; }),
    listChildren: impl.listChildren ?? (async (payload) => { calls.push(['listChildren', payload]); return { items: [] }; }),
    readChild: impl.readChild ?? (async (payload) => { calls.push(['readChild', payload]); return { messages: [] }; }),
    saveDraft: impl.saveDraft ?? (async (payload) => { calls.push(['saveDraft', payload]); return { ok: true }; }),
  };
  for (const reg of createSelectionIpcRegistrations({ selection, authorizeWindow: windows.authorize })) {
    reg.register(ipc.createOwner(reg.owner));
  }
  const event = { sender, senderFrame: sender.mainFrame };
  const invoke = (key, payload, e = event) => Promise.resolve().then(() => handlers.get(`selection:${key}`)(e, payload));
  return { handlers, calls, invoke, event };
}

test('selection IPC authorizes main windows and forwards all 5 channels to Rust Core', async () => {
  const { handlers, calls, invoke } = setup();
  assert.deepEqual([...handlers.keys()], [
    'selection:quote',
    'selection:create-child',
    'selection:list-children',
    'selection:read-child',
    'selection:save-draft',
  ]);
  await invoke('quote', { conversationId: 'conv-1', selection: { start: 0, end: 4 } });
  await invoke('create-child', { conversationId: 'conv-1', requestId: 'req-1' });
  await invoke('list-children', { conversationId: 'conv-1' });
  await invoke('read-child', { conversationId: 'conv-1', childId: 'child-1' });
  await invoke('save-draft', { conversationId: 'child-1', text: 'draft' });
  assert.deepEqual(calls.map(([op]) => op), ['quote', 'createChild', 'listChildren', 'readChild', 'saveDraft']);
});

test('selection IPC rejects missing conversationId, untrusted windows, and maps RPC domain error codes', async () => {
  const { invoke } = setup({
    impl: {
      readChild: async () => {
        const err = new Error('rpc');
        err.data = { code: 'SESSION_NOT_DIRECT_CHILD' };
        throw err;
      },
    },
  });
  await assert.rejects(invoke('quote', {}), /SESSION_TARGET_REQUIRED/);
  await assert.rejects(invoke('read-child', { conversationId: 'conv-1', childId: 'bad' }), /SESSION_NOT_DIRECT_CHILD/);

  const untrusted = setup({ role: 'permission-drag-float' });
  await assert.rejects(untrusted.invoke('quote', { conversationId: 'conv-1' }));
  assert.equal(untrusted.calls.length, 0);
});
