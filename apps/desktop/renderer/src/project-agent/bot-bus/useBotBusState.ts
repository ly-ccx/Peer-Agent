import { useEffect, useSyncExternalStore } from 'react';
import { botBusApi } from '../../clientApi';
import { createBotBusState } from './botBusState';

const botBus = createBotBusState(botBusApi);

export function useBotBusState() {
  const state = useSyncExternalStore(botBus.subscribe, botBus.getSnapshot);
  return { ...state, reload: botBus.reload, setMute: botBus.setMute };
}

const subscribeIdle = () => () => {};
const idleSignal = () => 0;

export function useBusTraceSignal(open: boolean) {
  return useSyncExternalStore(open ? botBus.subscribeTrace : subscribeIdle, open ? botBus.getTraceSignal : idleSignal);
}

// Only use while a control surface is open. A hidden window holds its last snapshot.
export function useBusRefresh(enabled: boolean, refresh: () => void) {
  useEffect(() => {
    if (!enabled) return;
    const visible = () => { if (document.visibilityState === 'visible') refresh(); };
    window.addEventListener('focus', visible);
    document.addEventListener('visibilitychange', visible);
    return () => {
      window.removeEventListener('focus', visible);
      document.removeEventListener('visibilitychange', visible);
    };
  }, [enabled, refresh]);
}
