import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import { WINDOW_SHORTCUTS, type WindowShortcut } from '../../../../electron/shared/desktop-shortcuts.mjs';

test('every window shortcut has bilingual recording copy and uses the native shortcut service', () => {
  for (const locale of ['zh-CN', 'en-US'] as const) {
    const i18n = createI18n(locale);
    for (const action of Object.keys(WINDOW_SHORTCUTS) as WindowShortcut[]) {
      assert.notEqual(i18n.t(`shortcuts.${action}`), `shortcuts.${action}`);
      assert.notEqual(i18n.t(`shortcuts.${action}.description`), `shortcuts.${action}.description`);
    }
  }
  const settings = readFileSync(new URL('./ShortcutsPanel.tsx', import.meta.url), 'utf8');
  assert.match(settings, /Object\.keys\(WINDOW_SHORTCUTS\)/);
  assert.match(settings, /updateShortcut\(action, accelerator\)/);
  assert.match(settings, /resetShortcut\(action\)/);
  assert.match(settings, /resetShortcut\('all'\)/);
  assert.doesNotMatch(settings, /newTask|quick.?chat|快速会话/i);
});
