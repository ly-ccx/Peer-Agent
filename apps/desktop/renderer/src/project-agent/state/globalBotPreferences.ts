import { useSyncExternalStore } from 'react';
import type { GlobalBotPreferences } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';

type PreferencesView = {
  readonly preferences?: GlobalBotPreferences;
  readonly saving?: boolean;
  readonly error?: 'conflict' | 'unavailable';
};

let view: PreferencesView = {};
let generation = 0;
let unsubscribe: (() => void) | undefined;
const listeners = new Set<() => void>();

function publish(next: PreferencesView) {
  view = next;
  for (const listener of listeners) listener();
}

export async function readGlobalBotPreferences(): Promise<void> {
  const source = ++generation;
  try {
    const result = await clientApi.projectAgentGlobalPreferencesGet();
    if (source !== generation) return;
    if (result.ok) publish({ ...view, preferences: result, error: view.error === 'conflict' ? view.error : undefined });
    else publish({ ...view, error: 'unavailable' });
  } catch {
    if (source === generation) publish({ ...view, error: 'unavailable' });
  }
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  if (listeners.size === 1) {
    unsubscribe = clientApi.onProjectAgentGlobalPreferencesChanged(preferences => {
      generation++;
      publish({ ...view, preferences, error: view.error === 'conflict' ? view.error : undefined });
    });
    void readGlobalBotPreferences();
  }
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0) {
      unsubscribe?.();
      unsubscribe = undefined;
    }
  };
}

export function useGlobalBotPreferences() {
  return useSyncExternalStore(subscribe, () => view);
}

export async function updateGlobalBotPreference(key: 'visible' | 'pinned', value: boolean) {
  const current = view.preferences;
  if (!current || view.saving || (key === 'pinned' && !current.visible)) return;
  const source = ++generation;
  publish({ preferences: current, saving: true });
  try {
    const patch = key === 'visible' ? { visible: value } : { pinned: value };
    const result = await clientApi.projectAgentGlobalPreferencesUpdate({ expectedRevision: current.revision, ...patch });
    if (result.ok) {
      if (source === generation) publish({ ...view, preferences: result });
      else await readGlobalBotPreferences();
    } else {
      const error = result.code === 'SETTINGS_CONFLICT' ? 'conflict' : 'unavailable';
      if (error === 'conflict') await readGlobalBotPreferences();
      publish({ ...view, error });
    }
  } catch {
    publish({ ...view, error: 'unavailable' });
  } finally {
    publish({ ...view, saving: false });
  }
}
