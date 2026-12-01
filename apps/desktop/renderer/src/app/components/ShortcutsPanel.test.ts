import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

test('shortcut settings and help keep New Task without a Quick Chat entry', () => {
  const settings = readFileSync(new URL('./ShortcutsPanel.tsx', import.meta.url), 'utf8');
  const help = readFileSync(new URL('../../project-agent/state/botShortcuts.ts', import.meta.url), 'utf8');
  assert.match(settings, /data-action="newTask"/);
  assert.match(settings, /updateShortcut\('newTask', accelerator\)/);
  assert.match(settings, /resetShortcut\('newTask'\)/);
  assert.doesNotMatch(settings + help, /quick.?chat|快速会话|全局快捷键|⌘⇧N|(?:Cmd|Ctrl)\+Shift\+N/i);
});
