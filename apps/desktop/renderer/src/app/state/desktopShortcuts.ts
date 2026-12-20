import { useEffect, useEffectEvent, useSyncExternalStore } from 'react';
import { interactionLayers } from '../components/interactionLayers';
import { clientApi } from '../../clientApi';
import { isImeKey } from '../../chat/state/compositionGuard';
import { resolveBotShortcut, type DesktopShortcut } from '../../project-agent/state/botShortcuts';
import { DEFAULT_SHORTCUT_SNAPSHOT, displayAccelerator, type ShortcutSnapshot } from '../../../../electron/shared/desktop-shortcuts.mjs';

export const isMacShortcuts = typeof navigator !== 'undefined' && /mac/i.test(navigator.platform);
export const displayShortcut = (accelerator: string) => displayAccelerator(accelerator, isMacShortcuts);

let snapshot: ShortcutSnapshot | null = null;
let disconnect: (() => void) | undefined;
let revision = 0;
const listeners = new Set<() => void>();

function receive(next: ShortcutSnapshot) {
  revision += 1;
  snapshot = next;
  for (const listener of listeners) listener();
}

export async function readDesktopShortcuts() {
  const startingRevision = revision;
  const current = await clientApi.getShortcutStatus();
  if (revision === startingRevision) receive(current);
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  if (!disconnect) {
    disconnect = clientApi.onShortcutsChanged(receive);
    void readDesktopShortcuts().catch(() => {});
  }
  return () => {
    listeners.delete(listener);
    if (!listeners.size) {
      disconnect?.();
      disconnect = undefined;
      revision += 1;
    }
  };
}

export function useDesktopShortcutSettings() {
  return useSyncExternalStore(subscribe, () => snapshot);
}

export function useDesktopShortcuts() {
  return useDesktopShortcutSettings() ?? DEFAULT_SHORTCUT_SNAPSHOT;
}

export function useDesktopShortcutHandler(handle: (action: DesktopShortcut, target: EventTarget | null) => boolean | void, enabled = true) {
  const dispatch = useEffectEvent(handle);
  useEffect(() => {
    if (!enabled) return;
    const recording = (target: EventTarget | null) =>
      target instanceof Element && Boolean(target.closest('.shortcut-recorder.is-recording'));
    const keydown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.repeat || isImeKey(event) || recording(event.target)) return;
      const palette = event.target instanceof Element && Boolean(event.target.closest('.conversation-search'));
      const bindings = (snapshot ?? DEFAULT_SHORTCUT_SNAPSHOT).bindings;
      const action = resolveBotShortcut(event, bindings, isMacShortcuts, palette);
      if (action && dispatch(action, event.target)) event.preventDefault();
    };
    const unsubscribe = clientApi.onShortcutAction(action => {
      if (!recording(document.activeElement)) dispatch(action, document.activeElement);
    });
    window.addEventListener('keydown', keydown);
    return () => {
      unsubscribe();
      window.removeEventListener('keydown', keydown);
    };
  }, [enabled]);
}

export function useStopReplyShortcut(stop: (() => void) | undefined, enabled: boolean, owner: { readonly current: HTMLElement | null }) {
  useDesktopShortcutHandler((action, target) => {
    if (action !== 'escape' && action !== 'stop') return;
    const surface = owner.current;
    if (!surface || surface.closest('[inert], [hidden]') || interactionLayers.topInteractive()) return;
    if (target instanceof Element && target.closest('.conversation-search, .bot-tray-scrim, .bot-overlay, .resource-workspace')) return;
    stop?.();
    return true;
  }, enabled && Boolean(stop));
}
