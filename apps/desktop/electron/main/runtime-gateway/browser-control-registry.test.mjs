import assert from 'node:assert/strict';
import test from 'node:test';
import {
  getActiveBrowserEntry,
  getActiveWebContentsId,
  registerBrowserWebContents,
  resetBrowserControlRegistryForTests,
  unregisterBrowserWebContents,
  waitForActiveBrowserEntry,
} from './browser-control-registry.mjs';

test.beforeEach(() => resetBrowserControlRegistryForTests());

test('resolves the active browser tab independently for each conversation', () => {
  registerBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
    active: true,
    url: 'https://example.com/a',
  });
  registerBrowserWebContents({
    webContentsId: 21,
    conversationId: 'conversation-b',
    browserTabId: 'b-1',
    active: true,
    url: 'https://example.com/b',
  });

  assert.equal(getActiveWebContentsId('conversation-a'), 11);
  assert.equal(getActiveWebContentsId('conversation-b'), 21);
  assert.equal(getActiveWebContentsId(), 21);
});

test('background registration does not steal the foreground window menu target', () => {
  registerBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
    active: true,
  });
  registerBrowserWebContents({
    webContentsId: 21,
    conversationId: 'conversation-b',
    browserTabId: 'b-1',
    active: true,
    claimForeground: false,
  });

  assert.equal(getActiveWebContentsId('conversation-a'), 11);
  assert.equal(getActiveWebContentsId('conversation-b'), 21);
  assert.equal(getActiveWebContentsId(), 11);
});

test('switching active tabs updates both conversation and foreground targets', () => {
  registerBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
    active: true,
  });
  registerBrowserWebContents({
    webContentsId: 12,
    conversationId: 'conversation-a',
    browserTabId: 'a-2',
    active: false,
  });
  registerBrowserWebContents({
    webContentsId: 12,
    conversationId: 'conversation-a',
    browserTabId: 'a-2',
    active: true,
  });

  assert.equal(getActiveBrowserEntry('conversation-a').browserTabId, 'a-2');
  assert.equal(getActiveWebContentsId(), 12);
});

test('never falls back from a missing conversation to another conversation', () => {
  registerBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
    active: true,
  });

  assert.equal(getActiveBrowserEntry('conversation-b'), null);
  assert.equal(getActiveWebContentsId('conversation-b'), null);
});

test('unregister only clears the matching conversation tab entry', () => {
  registerBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
    active: true,
  });
  registerBrowserWebContents({
    webContentsId: 21,
    conversationId: 'conversation-b',
    browserTabId: 'b-1',
    active: true,
  });

  assert.deepEqual(unregisterBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
  }), { ok: true, cleared: true });
  assert.equal(getActiveBrowserEntry('conversation-a'), null);
  assert.equal(getActiveWebContentsId('conversation-b'), 21);
});

test('rejects registrations without a browser tab identity', () => {
  assert.deepEqual(registerBrowserWebContents({ webContentsId: 1 }), {
    ok: false,
    error: 'invalid_browser_tab_id',
  });
});

test('waits for the requested conversation active target to register', async () => {
  const waiting = waitForActiveBrowserEntry('conversation-b', { timeoutMs: 100 });
  registerBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
    active: true,
  });
  registerBrowserWebContents({
    webContentsId: 21,
    conversationId: 'conversation-b',
    browserTabId: 'b-1',
    active: true,
  });

  const entry = await waiting;
  assert.equal(entry?.conversationId, 'conversation-b');
  assert.equal(entry?.webContentsId, 21);
});

test('returns null when the requested conversation target does not register before timeout', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  registerBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
    active: true,
  });

  const pending = waitForActiveBrowserEntry('conversation-b', { timeoutMs: 5 });
  t.mock.timers.tick(5);
  assert.equal(await pending, null);
});

test('returns an already registered target without waiting', async () => {
  registerBrowserWebContents({
    webContentsId: 11,
    conversationId: 'conversation-a',
    browserTabId: 'a-1',
    active: true,
  });

  const entry = await waitForActiveBrowserEntry('conversation-a', { timeoutMs: 100 });
  assert.equal(entry?.webContentsId, 11);
});

test('background metadata cannot reclaim a native active target, and another guest cannot replace its identity', () => {
  registerBrowserWebContents({ webContentsId: 11, conversationId: 'c', browserTabId: 'source', active: true });
  const native = { webContentsId: 12, conversationId: 'c', browserTabId: 'copy', active: true, surface: 'native', windowId: 'w', generation: 'g' };
  registerBrowserWebContents(native);
  registerBrowserWebContents({ webContentsId: 11, conversationId: 'c', browserTabId: 'source', active: true, metadataOnly: true });
  assert.equal(getActiveWebContentsId('c'), 12);
  assert.equal(registerBrowserWebContents({ ...native, generation: 'old' }).ok, false);
  assert.equal(registerBrowserWebContents({ ...native, surface: undefined }).ok, false);
  assert.equal(getActiveWebContentsId('c'), 12);
  registerBrowserWebContents({ webContentsId: 11, conversationId: 'c', browserTabId: 'source', active: true });
  assert.equal(getActiveWebContentsId('c'), 11);
});

test('native crash tombstone blocks implicit replacement and is retired by a new explicit selection', () => {
  const native = { webContentsId: 12, conversationId: 'c', browserTabId: 'copy', active: true, surface: 'native', windowId: 'w', generation: 'g', available: false };
  registerBrowserWebContents(native);
  assert.equal(getActiveBrowserEntry('c').available, false);
  registerBrowserWebContents({ webContentsId: 11, conversationId: 'c', browserTabId: 'source', active: true, metadataOnly: true });
  assert.equal(getActiveBrowserEntry('c').browserTabId, 'copy');
  registerBrowserWebContents({ webContentsId: 11, conversationId: 'c', browserTabId: 'source', active: true });
  assert.equal(getActiveBrowserEntry('c').browserTabId, 'source');
  assert.equal(unregisterBrowserWebContents({ webContentsId: 12, conversationId: 'c', browserTabId: 'copy' }).cleared, false);
});
