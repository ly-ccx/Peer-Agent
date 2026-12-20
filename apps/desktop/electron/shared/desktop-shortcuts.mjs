const primary = 'CommandOrControl';

export const WINDOW_SHORTCUTS = Object.freeze({
  globalSearch: primary + '+K',
  toggleSidebar: primary + '+\\',
  newConversation: primary + '+N',
  newBot: primary + '+Shift+N',
  // Keep the persisted action ID for custom Work Panel bindings.
  toggleDrawer: primary + '+Shift+P',
  filterBots: primary + '+F',
});

export const FIXED_SHORTCUTS = Object.freeze({
  back: primary + '+[',
  forward: primary + '+]',
  settings: primary + '+,',
  stop: primary + '+.',
  switchBot: Array.from({ length: 9 }, (_, index) => primary + '+' + (index + 1)),
});

export const DEFAULT_SHORTCUT_SNAPSHOT = {
  bindings: Object.fromEntries(Object.entries(WINDOW_SHORTCUTS).map(([action, accelerator]) =>
    [action, { accelerator, isDefault: true }])),
  sendMessage: 'enter',
};

export const SEND_SHORTCUTS = Object.freeze({
  enter: 'Enter',
  'mod-enter': primary + '+Enter',
});

const aliases = new Map([
  ['cmdorctrl', primary], ['commandorcontrol', primary],
  ['cmd', 'Command'], ['command', 'Command'], ['meta', 'Command'], ['super', 'Command'],
  ['ctrl', 'Control'], ['control', 'Control'],
  ['alt', 'Alt'], ['option', 'Alt'], ['shift', 'Shift'],
]);
const modifierOrder = [primary, 'Command', 'Control', 'Alt', 'Shift'];
const specialKeys = new Map([
  'Space', 'Tab', 'Escape', 'Enter', 'Backspace', 'Delete', 'Insert', 'Home', 'End',
  'PageUp', 'PageDown', 'Up', 'Down', 'Left', 'Right', 'Plus',
].map(key => [key.toLowerCase(), key]));

function acceleratorKey(key) {
  if (key === ' ') return 'Space';
  if (key === '+') return 'Plus';
  if (/^[A-Z0-9\x21-\x7e]$/i.test(key) || /^F(?:[1-9]|1[0-9]|2[0-4])$/i.test(key)) return key.toUpperCase();
  if (typeof key !== 'string') return '';
  return specialKeys.get(key.toLowerCase().replace(/^arrow/, '')) ?? '';
}

export function normalizeAccelerator(value, isMac) {
  if (typeof value !== 'string' || value.length > 100) return '';
  const parts = value.split('+').map(part => part.trim());
  const key = acceleratorKey(parts.pop());
  const modifiers = new Set(parts.map(part => {
    const mod = aliases.get(part.toLowerCase());
    return mod === (isMac ? 'Command' : 'Control') ? primary : mod;
  }));
  if (!key || modifiers.has(undefined) || modifiers.size !== parts.length
    || ![primary, 'Control', 'Alt'].some(mod => modifiers.has(mod))
    || (!isMac && modifiers.has('Command'))) return '';
  return [...modifierOrder.filter(mod => modifiers.has(mod)), key].join('+');
}

const codeKeys = {
  Backquote: '`', Minus: '-', Equal: '=', BracketLeft: '[', BracketRight: ']',
  Backslash: '\\', Semicolon: ';', Quote: "'", Comma: ',', Period: '.', Slash: '/',
};

export function acceleratorFromInput({ key, code, metaKey, ctrlKey, altKey, shiftKey }, isMac) {
  if (!metaKey && !ctrlKey && !altKey) return '';
  // Option can produce composed characters or Dead keys. Physical fallback keeps
  // those chords expressible as Electron accelerators on the same keyboard.
  const fallback = codeKeys[code] ?? (/^(Key|Digit)/.test(code ?? '') ? code.replace(/^(Key|Digit)/, '') : '');
  const physicalKey = (isMac && altKey || shiftKey) && fallback ? fallback : key;
  const parts = [metaKey && 'Command', ctrlKey && 'Control', altKey && 'Alt', shiftKey && 'Shift', acceleratorKey(physicalKey)];
  return normalizeAccelerator(parts.filter(Boolean).join('+'), isMac);
}

export function displayAccelerator(accelerator, isMac) {
  const parts = accelerator.split('+');
  const key = parts.pop();
  const labels = { [primary]: isMac ? '⌘' : 'Ctrl', Command: '⌘', Control: isMac ? '⌃' : 'Ctrl', Alt: isMac ? '⌥' : 'Alt', Shift: isMac ? '⇧' : 'Shift' };
  return [...parts.map(mod => labels[mod] ?? mod), key === 'Escape' ? 'Esc' : key === 'Plus' ? '+' : key].join(isMac ? '' : '+');
}

export function isComposerSendKey(input, preference, isMac) {
  if (input.key !== 'Enter' || input.isComposing || input.keyCode === 229 || input.shiftKey || input.altKey) return false;
  if (preference === 'enter') return !input.metaKey && !input.ctrlKey;
  return isMac ? input.metaKey && !input.ctrlKey : input.ctrlKey && !input.metaKey;
}
