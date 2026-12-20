import {
  FIXED_SHORTCUTS, acceleratorFromInput, type MenuShortcut, type ShortcutSnapshot,
} from '../../../../electron/shared/desktop-shortcuts.mjs';

export type DesktopShortcut = MenuShortcut | 'back' | 'forward' | 'stop' | 'escape' | `switchBot:${number}`;

export function resolveBotShortcut(
  event: KeyboardEvent,
  bindings: ShortcutSnapshot['bindings'],
  isMac: boolean,
  palette: boolean,
): DesktopShortcut | undefined {
  if (event.key === 'Escape' && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey) return 'escape';
  const chord = acceleratorFromInput(event, isMac);
  for (const action of Object.keys(bindings) as Array<keyof typeof bindings>) {
    if (bindings[action].accelerator === chord) return action;
  }
  for (const action of ['settings', 'back', 'forward', 'stop'] as const) {
    if (chord === FIXED_SHORTCUTS[action]) return action;
  }
  const index = FIXED_SHORTCUTS.switchBot.indexOf(chord);
  if (!palette && index >= 0) return `switchBot:${index}`;
}
