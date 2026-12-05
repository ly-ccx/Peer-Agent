import assert from 'node:assert/strict';
import test from 'node:test';
import {
  DEFAULT_SHORTCUT_SNAPSHOT, acceleratorFromInput, isComposerSendKey,
} from '../../../../electron/shared/desktop-shortcuts.mjs';
import { resolveBotShortcut } from './botShortcuts.ts';

function key(key: string, overrides: Partial<KeyboardEvent> = {}) {
  return { key, metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, ...overrides } as KeyboardEvent;
}
const { bindings } = DEFAULT_SHORTCUT_SNAPSHOT;

test('N starts a conversation and Shift+N opens bot creation on both platforms', () => {
  assert.equal(resolveBotShortcut(key('n'), bindings, true, false), 'newConversation');
  assert.equal(resolveBotShortcut(key('N', { shiftKey: true }), bindings, true, false), 'newBot');
  assert.equal(resolveBotShortcut(key('n', { metaKey: false, ctrlKey: true }), bindings, false, false), 'newConversation');
  assert.equal(resolveBotShortcut(key('n', { metaKey: true, ctrlKey: true }), bindings, true, false), undefined);
});

test('live binding replacements and fixed navigation resolve without stealing palette number keys', () => {
  const updated = { ...bindings, globalSearch: { accelerator: 'CommandOrControl+Shift+J', isDefault: false } };
  assert.equal(resolveBotShortcut(key('k'), updated, true, false), undefined);
  assert.equal(resolveBotShortcut(key('J', { shiftKey: true }), updated, true, false), 'globalSearch');
  assert.equal(resolveBotShortcut(key('9'), bindings, true, false), 'switchBot:8');
  assert.equal(resolveBotShortcut(key('9'), bindings, true, true), undefined);
  assert.equal(resolveBotShortcut(key('['), bindings, true, false), 'back');
  assert.equal(resolveBotShortcut(key(']'), bindings, true, false), 'forward');
  assert.equal(resolveBotShortcut(key(','), bindings, true, false), 'settings');
  assert.equal(resolveBotShortcut(key('.'), bindings, true, false), 'stop');
  assert.equal(acceleratorFromInput(key('∆', { code: 'KeyJ', altKey: true }), true), 'CommandOrControl+Alt+J');
});

test('Composer sends only the configured Enter chord and preserves IME and newline keys', () => {
  const enter = key('Enter', { metaKey: false });
  assert.equal(isComposerSendKey(enter, 'enter', true), true);
  assert.equal(isComposerSendKey({ ...enter, shiftKey: true }, 'enter', true), false);
  assert.equal(isComposerSendKey({ ...enter, metaKey: true }, 'enter', true), false);
  assert.equal(isComposerSendKey(enter, 'mod-enter', true), false);
  assert.equal(isComposerSendKey({ ...enter, metaKey: true }, 'mod-enter', true), true);
  assert.equal(isComposerSendKey({ ...enter, ctrlKey: true }, 'mod-enter', false), true);
  assert.equal(isComposerSendKey({ ...enter, metaKey: true }, 'mod-enter', false), false);
  for (const override of [{ isComposing: true }, { keyCode: 229 }, { altKey: true }]) {
    assert.equal(isComposerSendKey({ ...enter, ...override }, 'enter', true), false);
    assert.equal(isComposerSendKey({ ...enter, metaKey: true, ...override }, 'mod-enter', true), false);
  }
});
