export const DEFAULT_SHORTCUTS = Object.freeze({
  newTask: 'CommandOrControl+N',
  // Appshots: no default global shortcut while double-⌘ is deferred (user decision
  // 2026-07-30: wait for developer signing). Capture remains available via settings
  // "Test capture" only — do not occupy ⌘⇧A or any other accelerator.
});

const RESERVED_SHORTCUTS = new Set(
  process.platform === 'darwin'
    ? ['Command+Space', 'Command+Tab', 'Command+Option+Escape']
    : ['Alt+Tab', 'Control+Alt+Delete', 'Meta+L'],
);

export function normalizeShortcut(value) {
  if (typeof value !== 'string') return '';
  return value
    .split('+')
    .map((part) => part.trim())
    .filter(Boolean)
    .join('+');
}

export function validateShortcut(value) {
  const accelerator = normalizeShortcut(value);
  if (!accelerator) return { valid: false, reason: 'empty' };
  const parts = accelerator.split('+');
  const modifiers = new Set(['Command', 'Cmd', 'CommandOrControl', 'CmdOrCtrl', 'Control', 'Ctrl', 'Alt', 'Option', 'Shift', 'Super', 'Meta']);
  const keys = parts.filter((part) => !modifiers.has(part));
  if (keys.length !== 1 || parts.length < 2) return { valid: false, reason: 'modifier-required' };
  if (RESERVED_SHORTCUTS.has(accelerator)) return { valid: false, reason: 'system-reserved' };
  return { valid: true, accelerator };
}

/** Settings for shortcuts handled inside the desktop window. */
export function createShortcutService({ settingsStore }) {
  function readShortcuts() {
    const shortcuts = settingsStore.getAll().shortcuts;
    return shortcuts && typeof shortcuts === 'object' && !Array.isArray(shortcuts) ? shortcuts : {};
  }

  function status() {
    const configured = normalizeShortcut(readShortcuts().newTask) || DEFAULT_SHORTCUTS.newTask;
    return {
      newTask: {
        configured,
        active: configured,
        registered: true,
        error: null,
        isDefault: configured === DEFAULT_SHORTCUTS.newTask,
      },
      // Appshot has no global hotkey while double-⌘ is deferred.
      appshot: {
        configured: '',
        active: null,
        registered: false,
        error: null,
        isDefault: true,
      },
    };
  }

  function update(action, accelerator) {
    if (action !== 'newTask') return { success: false, error: 'unknown-action', ...status() };
    const validation = validateShortcut(accelerator);
    if (!validation.valid) return { success: false, error: validation.reason, ...status() };

    settingsStore.merge({
      shortcuts: { ...readShortcuts(), newTask: validation.accelerator },
    });
    return { success: true, error: null, ...status() };
  }

  function reset(action) {
    return update(action, DEFAULT_SHORTCUTS.newTask);
  }

  return { update, reset, status };
}
