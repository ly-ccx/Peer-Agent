import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import test from 'node:test';
import { setImmediate as turn } from 'node:timers/promises';
import { createClassicCoreBridge } from './classic-core-bridge.mjs';
import { createMainWindowRecovery, isWindowReadyForUi, sendWhenReady } from './main-window-recovery.mjs';
import { attachLineReader } from './peer-core-client.mjs';

test('frame slices admit timers and reverse calls in order and clear the cursor on close', async () => {
  const stream = new PassThrough();
  const seen = [];
  let timerAt;
  const reader = attachLineReader(stream, {
    isActive: () => true, onOverflow: assert.fail,
    onLine: raw => seen.push(JSON.parse(raw).id),
  });
  const timer = setTimeout(() => { timerAt = seen.length; }, 0);
  const rows = Array.from({ length: 60000 }, (_, id) => JSON.stringify({ id, method: id === 30000 ? 'host.call' : 'event' }));
  const data = Buffer.from(rows.join('\n') + '\n');
  stream.write(data.subarray(0, 5));
  stream.write(data.subarray(5));
  while (seen.length < rows.length) await turn();
  clearTimeout(timer);
  assert.ok(timerAt < rows.length && reader.stats.yields > 0);
  assert.deepEqual(seen, rows.map((_, id) => id));
  stream.write(data);
  stream.emit('close');
  const count = seen.length;
  await turn();
  assert.equal(seen.length, count);
  assert.equal(reader.stats.depth, 0);
});

test('no consumer skips projection reads and sends while system notification is retained', async () => {
  let alerts = 0, reads = 0, sends = 0;
  const bridge = createClassicCoreBridge({
    hasUi: () => false,
    getClient: () => ({ isReady: () => true, request: async () => { reads++; } }),
    broadcast: () => sends++,
    onProjectBotConversationChanged: () => alerts++,
  });
  for (const method of ['changed', 'conversationChanged', 'globalPreferences.changed', 'activity']) {
    bridge.handleNotification('project.bot.' + method, { workspaceId: 'w', workspaceIds: ['w'] });
  }
  await turn();
  assert.deepEqual([alerts, reads, sends], [1, 0, 0]);
});

test('abort, subframe, clean exit, close and quit cannot arm reloads', async () => {
  for (const event of ['clean-exit', 'close', 'before-quit']) {
    const app = Object.assign(new EventEmitter(), { getVersion: () => 'test' });
    const wc = Object.assign(new EventEmitter(), { isDestroyed: () => false, isLoadingMainFrame: () => false });
    const win = Object.assign(new EventEmitter(), { webContents: wc, isDestroyed: () => false });
    let calls = 0;
    const recovery = createMainWindowRecovery({ app, win, delays: [0, 0], log: assert.fail, loadRendererWindow: () => calls++ });
    recovery.load();
    wc.emit('did-finish-load');
    wc.emit('did-fail-load', {}, -3, '', '', true);
    wc.emit('did-fail-load', {}, -7, '', '', false);
    assert.ok(isWindowReadyForUi(win));
    if (event === 'close') win.emit('close', {});
    if (event === 'before-quit') app.emit('before-quit');
    wc.emit('render-process-gone', {}, { reason: event === 'clean-exit' ? event : 'crashed' });
    await turn();
    assert.equal(calls, 1);
    win.emit('closed');
  }
});

test('failed generation discards navigation intents and late rejections', async () => {
  const app = Object.assign(new EventEmitter(), { getVersion: () => 'test' });
  const wc = Object.assign(new EventEmitter(), { isDestroyed: () => false, send: assert.fail });
  const win = Object.assign(new EventEmitter(), { webContents: wc, isDestroyed: () => false });
  const loads = [], logs = [];
  const controller = createMainWindowRecovery({
    app, win, delays: [0, 0], log: row => logs.push(row),
    loadRendererWindow: () => new Promise((_resolve, reject) => loads.push(reject)),
  });
  controller.load();
  sendWhenReady(win, 'open', 'private');
  wc.emit('render-process-gone', {}, { reason: 'crashed', exitCode: 5 });
  assert.equal(controller.state.intents.size, 0);
  await new Promise(resolve => setTimeout(resolve, 15));
  assert.equal(loads.length, 2);
  loads[0](new Error('private'));
  await turn();
  wc.emit('did-finish-load');
  assert.ok(isWindowReadyForUi(win));
  assert.equal(logs.length, 1);
  assert.doesNotMatch(JSON.stringify(logs), /private/);
  win.emit('closed');
});

test('fragmented UTF-8 is decoded once at the boundary and oversized input is rejected', () => {
  const stream = new EventEmitter();
  const lines = [];
  let overflow = 0;
  const reader = attachLineReader(stream, {
    isActive: () => true, onLine: line => lines.push(line), onOverflow: () => overflow++,
  });
  for (const byte of Buffer.from('中文\r\n')) stream.emit('data', Buffer.from([byte]));
  assert.deepEqual(lines, ['中文']);
  const block = Buffer.alloc(1024 * 1024, 65);
  for (let i=0; i<64; i++) stream.emit('data', block);
  assert.equal(overflow, 0);
  stream.emit('data', Buffer.from('x'));
  assert.equal(overflow, 1);
  assert.equal(reader.stats.depth, 0);
});
