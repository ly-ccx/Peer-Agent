export const WINDOW_SHORTCUTS: Readonly<Record<
  'globalSearch' | 'toggleSidebar' | 'newConversation' | 'newBot' | 'toggleDrawer' | 'filterBots', string
>>;
export type WindowShortcut = keyof typeof WINDOW_SHORTCUTS;
export type SendMessageShortcut = 'enter' | 'mod-enter';
export type MenuShortcut = WindowShortcut | 'settings';
export type ShortcutSnapshot = {
  readonly bindings: Readonly<Record<WindowShortcut, { readonly accelerator: string; readonly isDefault: boolean }>>;
  readonly sendMessage: SendMessageShortcut;
};
export type ShortcutSaveResult = {
  readonly success: boolean;
  readonly error: 'unknown-action' | 'invalid' | 'system-reserved' | 'conflict' | null;
  readonly snapshot: ShortcutSnapshot;
};
export const FIXED_SHORTCUTS: Readonly<Record<'back' | 'forward' | 'settings' | 'stop', string> & { switchBot: readonly string[] }>;
export const DEFAULT_SHORTCUT_SNAPSHOT: ShortcutSnapshot;
export const SEND_SHORTCUTS: Readonly<Record<SendMessageShortcut, string>>;
type ShortcutInput = Pick<KeyboardEvent, 'key' | 'metaKey' | 'ctrlKey' | 'altKey' | 'shiftKey'> & Partial<Pick<KeyboardEvent, 'code'>>;
export function normalizeAccelerator(value: unknown, isMac: boolean): string;
export function acceleratorFromInput(input: ShortcutInput, isMac: boolean): string;
export function displayAccelerator(accelerator: string, isMac: boolean): string;
export function isComposerSendKey(input: ShortcutInput & Partial<Pick<KeyboardEvent, 'isComposing' | 'keyCode' | 'repeat'>>, preference: SendMessageShortcut, isMac: boolean): boolean;
