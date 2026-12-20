import { FIXED_SHORTCUTS, WINDOW_SHORTCUTS, normalizeAccelerator } from '../shared/desktop-shortcuts.mjs';

import { COMPUTER_USE_STOP_ACCELERATOR } from './computer-use-hotkey.mjs';

const primary = 'CommandOrControl+';
const nativeKeys = [
  ...['A', 'C', 'H', 'M', 'Q', 'R', 'V', 'W', 'X', 'Z', 'Shift+H', 'Shift+V', 'Shift+Z',
    'Shift+R', 'Alt+Shift+R', 'Alt+I', 'Shift+I', 'Alt+H'].map(key => primary + key),
  'F11', 'Alt+Tab', 'Control+Alt+Delete', 'Command+Space', 'Command+Tab', 'Command+Alt+Escape',
];
const reservedKeys = [
  ...nativeKeys, FIXED_SHORTCUTS.back, FIXED_SHORTCUTS.forward, FIXED_SHORTCUTS.settings,
  FIXED_SHORTCUTS.stop, ...FIXED_SHORTCUTS.switchBot,
  primary + 'Enter', COMPUTER_USE_STOP_ACCELERATOR,
];

/** Owns only desktop shortcut preferences. Unknown and retired settings are retained on disk. */
export function createShortcutService({ settingsStore, isMac = process.platform === 'darwin' }) {
  const reserved = new Set(reservedKeys.map(key => normalizeAccelerator(key, isMac)).filter(Boolean));

  function readShortcuts() {
    const value = settingsStore.getAll().shortcuts;
    return value && typeof value === 'object' && !Array.isArray(value) ? value : {};
  }

  function validate(action, value, bindings) {
    const accelerator = normalizeAccelerator(value, isMac);
    if (!accelerator) return { error: 'invalid' };
    if (reserved.has(accelerator)) return { error: 'system-reserved' };
    if (Object.entries(WINDOW_SHORTCUTS).some(([other, original]) =>
      other !== action && (original === accelerator || bindings[other]?.accelerator === accelerator))) {
      return { error: 'conflict' };
    }
    return { accelerator };
  }

  function status(shortcuts = readShortcuts()) {
    const bindings = {};
    for (const [action, original] of Object.entries(WINDOW_SHORTCUTS)) {
      const { accelerator = original } = validate(action, shortcuts[action], bindings);
      bindings[action] = { accelerator, isDefault: accelerator === original };
    }
    return { bindings, sendMessage: shortcuts.sendMessage === 'mod-enter' ? 'mod-enter' : 'enter' };
  }

  function commit(shortcuts) {
    const saved = settingsStore.merge({ shortcuts });
    if (saved && typeof saved.then === 'function') {
      return saved.then((resolved) => ({
        success: true,
        error: null,
        snapshot: status(resolved?.shortcuts ?? shortcuts),
      }));
    }
    return { success: true, error: null, snapshot: status(saved?.shortcuts ?? shortcuts) };
  }

  function failure(error, snapshot = status()) {
    return { success: false, error, snapshot };
  }

  function update(action, value) {
    const shortcuts = readShortcuts();
    if (action === 'sendMessage') {
      if (value !== 'enter' && value !== 'mod-enter') return failure('invalid');
      return commit({ ...shortcuts, sendMessage: value });
    }
    if (!Object.hasOwn(WINDOW_SHORTCUTS, action)) return failure('unknown-action');
    const snapshot = status(shortcuts);
    const { accelerator, error } = validate(action, value, snapshot.bindings);
    if (error) return failure(error, snapshot);
    return commit({ ...shortcuts, [action]: accelerator });
  }

  function reset(action) {
    if (action !== 'all' && !Object.hasOwn(WINDOW_SHORTCUTS, action)) return failure('unknown-action');
    const shortcuts = { ...readShortcuts() };
    if (action === 'all') {
      for (const id of [...Object.keys(WINDOW_SHORTCUTS), 'sendMessage']) delete shortcuts[id];
    } else {
      delete shortcuts[action];
    }
    return commit(shortcuts);
  }

  return { update, reset, status };
}
