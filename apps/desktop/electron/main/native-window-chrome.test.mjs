import assert from 'node:assert/strict';
import test from 'node:test';
import { EventEmitter } from 'node:events';
import { bindNativeFullscreen, nativeInsetChrome } from './native-window-chrome.mjs';

test('macOS native chrome centers traffic lights in the 48px header and follows appearance', () => {
  const lights = { titleBarStyle: 'hiddenInset', trafficLightPosition: { x: 16, y: 18 } };
  assert.deepEqual(nativeInsetChrome('darwin', { mode: 'light' }, { shouldUseDarkColors: true }), { ...lights, backgroundColor: '#FAFAFB' });
  assert.deepEqual(nativeInsetChrome('darwin', { mode: 'dark' }, { shouldUseDarkColors: false }), { ...lights, backgroundColor: '#19191C' });
  assert.equal(nativeInsetChrome('darwin', { mode: 'system' }, { shouldUseDarkColors: true }).backgroundColor, '#19191C');
  assert.equal(nativeInsetChrome('darwin', { mode: 'system' }, { shouldUseDarkColors: false }).backgroundColor, '#FAFAFB');
  assert.equal(nativeInsetChrome('darwin', {}, { shouldUseDarkColors: true }).backgroundColor, '#19191C');
  assert.deepEqual(nativeInsetChrome('linux', { mode: 'dark' }, { shouldUseDarkColors: true }), {});
});

test('fullscreen changes reuse the read-only window channel, including the first load', () => {
  const sent = [];
  const win = new EventEmitter();
  win.isDestroyed = () => false;
  win.isFullScreen = () => false;
  win.webContents = new EventEmitter();
  win.webContents.isDestroyed = () => false;
  win.webContents.send = (channel, payload) => sent.push([channel, payload]);
  bindNativeFullscreen(win);
  win.webContents.emit('did-finish-load');
  win.isFullScreen = () => true;
  win.emit('enter-full-screen');
  win.isFullScreen = () => false;
  win.emit('leave-full-screen');
  assert.deepEqual(sent, [
    ['window:fullscreen-changed', { fullscreen: false }],
    ['window:fullscreen-changed', { fullscreen: true }],
    ['window:fullscreen-changed', { fullscreen: false }],
  ]);
});
