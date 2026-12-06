import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { createSettingsStore } from './settings-store.mjs';
import { createShortcutService } from './shortcut-service.mjs';
import { DEFAULT_SHORTCUT_SNAPSHOT, WINDOW_SHORTCUTS } from '../shared/desktop-shortcuts.mjs';

function fixture(t, initial = {}, isMac = true) {
  const root = mkdtempSync(join(tmpdir(), 'peer-shortcuts-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const settingsFile = join(root, 'settings.json');
  writeFileSync(settingsFile, JSON.stringify({ schemaVersion: 3, ...initial }));
  const open = () => createShortcutService({ settingsStore: createSettingsStore({ settingsFile }), isMac });
  return { service: open(), open, read: () => JSON.parse(readFileSync(settingsFile, 'utf8')) };
}

test('default shortcuts are window-local and retire Classic newTask, Quick Chat and Appshots', t => {
  const source = readFileSync(new URL('./main.mjs', import.meta.url), 'utf8');
  assert.doesNotMatch(source, /globalShortcut\.register|shortcutService\.register\(/);
  for (const accelerator of ['CommandOrControl+Shift+N', 'Control+Shift+N']) {
    const shortcuts = { quickChat: accelerator, newTask: 'CommandOrControl+T', appshot: 'CommandOrControl+Shift+A' };
    const { service, read } = fixture(t, { shortcuts });
    assert.deepEqual(service.status(), DEFAULT_SHORTCUT_SNAPSHOT);
    assert.equal(WINDOW_SHORTCUTS.newConversation, 'CommandOrControl+N');
    assert.equal(WINDOW_SHORTCUTS.newBot, 'CommandOrControl+Shift+N');
    for (const retired of Object.keys(shortcuts)) {
      assert.equal(service.update(retired, accelerator).error, 'unknown-action');
      assert.equal(service.reset(retired).error, 'unknown-action');
    }
    assert.deepEqual(read().shortcuts, shortcuts);
    assert.equal(service.update('newBot', 'CommandOrControl+Shift+A').success, true);
  }
});

test('shortcuts persist, reject normalized conflicts and reserve fixed or system actions', t => {
  const { service, open, read } = fixture(t, { shortcuts: { newTask: 'CommandOrControl+T' }, locale: 'zh-CN' });
  assert.equal(service.update('globalSearch', 'Shift + Cmd + J').success, true);
  assert.equal(service.update('filterBots', 'CmdOrCtrl+Shift+j').error, 'conflict');
  assert.equal(service.update('filterBots', 'Command+N').error, 'conflict');
  for (const chord of ['Command+Space', 'Command+Q', 'Command+,', 'Command+.', 'Command+Shift+.', 'Command+1', 'Command+Enter']) {
    assert.equal(service.update('newConversation', chord).error, 'system-reserved', chord);
  }
  assert.equal(service.update('newConversation', 'Shift').error, 'invalid');
  assert.equal(service.update('newConversation', 'CommandOrControl+☃').error, 'invalid');
  assert.equal(service.update('sendMessage', 'mod-enter').success, true);
  assert.equal(open().status().bindings.globalSearch.accelerator, 'CommandOrControl+Shift+J');
  assert.equal(open().status().sendMessage, 'mod-enter');
  assert.equal(service.reset('globalSearch').snapshot.bindings.globalSearch.isDefault, true);
  assert.equal(open().status().sendMessage, 'mod-enter');
  assert.deepEqual(service.reset('all').snapshot, DEFAULT_SHORTCUT_SNAPSHOT);
  assert.deepEqual(read().shortcuts, { newTask: 'CommandOrControl+T' });
  assert.equal(read().locale, 'zh-CN');
});

test('legacy malformed and duplicate overrides have a deterministic usable projection', t => {
  const { service } = fixture(t, { shortcuts: { globalSearch: 'Ctrl+J', toggleSidebar: 'CommandOrControl+J',
    newBot: 'Cmd+Q', newConversation: null, sendMessage: 'invalid' } }, false);
  assert.equal(service.status().bindings.globalSearch.accelerator, 'CommandOrControl+J');
  assert.equal(service.status().bindings.toggleSidebar.accelerator, WINDOW_SHORTCUTS.toggleSidebar);
  assert.equal(service.status().bindings.newBot.isDefault, true);
  assert.equal(service.status().bindings.newConversation.isDefault, true);
  assert.equal(service.status().sendMessage, 'enter');
  assert.equal(service.update('sendMessage', 'nope').success, false);
});
