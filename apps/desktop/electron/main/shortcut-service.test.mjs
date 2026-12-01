import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createShortcutService, DEFAULT_SHORTCUTS, validateShortcut } from './shortcut-service.mjs';

function fixture(initial = {}) {
  let settings = initial;
  const settingsStore = {
    getAll: () => settings,
    merge(partial) {
      settings = { ...settings, ...partial };
      return settings;
    },
  };
  return { service: createShortcutService({ settingsStore }), getSettings: () => settings };
}

test('rejects shortcuts without a non-modifier key', () => {
  assert.equal(validateShortcut('CommandOrControl').valid, false);
});

test('desktop startup does not register the retired global shortcut', () => {
  const source = readFileSync(new URL('./main.mjs', import.meta.url), 'utf8');
  assert.doesNotMatch(source, /\bglobalShortcut\b|shortcutService\.register\(/);

  for (const accelerator of ['CommandOrControl+Shift+N', 'Control+Shift+N']) {
    const { service, getSettings } = fixture({ shortcuts: { quickChat: accelerator } });
    assert.deepEqual(DEFAULT_SHORTCUTS, { newTask: 'CommandOrControl+N' });
    assert.equal(Object.hasOwn(service.status(), 'quickChat'), false);
    assert.equal(service.update('quickChat', accelerator).success, false);
    assert.equal(service.update(accelerator).success, false);
    assert.equal(service.reset('quickChat').success, false);
    assert.equal(getSettings().shortcuts.newTask, undefined);
  }
});

test('New Task defaults to CommandOrControl+N and can reuse the released accelerator locally', () => {
  const { service, getSettings } = fixture();
  assert.equal(service.status().newTask.configured, 'CommandOrControl+N');
  assert.equal(service.status().newTask.registered, true);
  const updated = service.update('newTask', 'CommandOrControl+Shift+N');
  assert.equal(updated.success, true);
  assert.equal(updated.newTask.configured, 'CommandOrControl+Shift+N');
  assert.equal(updated.newTask.isDefault, false);
  assert.equal(getSettings().shortcuts.newTask, 'CommandOrControl+Shift+N');

  assert.equal(service.update('newTask', 'Shift').success, false);
  assert.equal(service.status().newTask.configured, 'CommandOrControl+Shift+N');
  assert.equal(service.reset('newTask').newTask.configured, 'CommandOrControl+N');
});

test('appshot has no default global shortcut and does not occupy CommandOrControl+Shift+A', () => {
  assert.equal(Object.hasOwn(DEFAULT_SHORTCUTS, 'appshot'), false);
  const { service } = fixture({ shortcuts: { appshot: 'CommandOrControl+Shift+A' } });
  assert.equal(service.status().appshot.registered, false);
  assert.equal(service.status().appshot.configured, '');
  assert.equal(service.status().appshot.active, null);
});
