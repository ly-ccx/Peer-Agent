import type { BotBusApi, BotBusNotice, BotBusResult, HostLeaseSnapshot } from '@peer-agent/protocol';

export async function busRequest<T>(request: () => Promise<BotBusResult<T>>): Promise<BotBusResult<T>> {
  try {
    return await request();
  } catch {
    return { ok: false, code: 'CORE_DISCONNECTED' };
  }
}

export interface BotBusState {
  readonly snapshot: HostLeaseSnapshot | null;
  readonly error: string | null;
  readonly savingMute: boolean;
}

export function createBotBusState(api: BotBusApi) {
  let state: BotBusState = { snapshot: null, error: null, savingMute: false };
  const listeners = new Set<() => void>();
  const traceListeners = new Set<() => void>();
  let traceSignal = 0;
  function traceChanged() {
    traceSignal++;
    for (const listener of traceListeners) listener();
  }
  let unsubscribe: (() => void) | undefined;
  let refresh: Promise<void> | undefined;
  let refreshAgain = false;
  let generation = 0;
  let snapshotRevision = 0;

  function publish(patch: Partial<BotBusState>) {
    state = { ...state, ...patch };
    for (const listener of listeners) listener();
  }

  function reload(): Promise<void> {
    if (refresh) {
      refreshAgain = true;
      return refresh;
    }
    refresh = (async () => {
      do {
        refreshAgain = false;
        const readingGeneration = generation;
        const revision = snapshotRevision;
        const result = await busRequest(() => api.list());
        if (generation !== readingGeneration || revision !== snapshotRevision) continue;
        if (result.ok) {
          const reconnected = state.error !== null;
          publish({
            snapshot: { leases: result.leases, mutes: result.mutes, seq: result.seq },
            error: null,
          });
          if (reconnected) traceChanged();
        } else {
          publish({ error: result.code });
        }
      } while (refreshAgain);
    })().finally(() => { refresh = undefined; });
    return refresh;
  }

  function notice(update: BotBusNotice) {
    if (update.type === 'disconnected') {
      generation++;
      refreshAgain = false;
      publish({ error: 'CORE_DISCONNECTED' });
    } else if (update.type === 'ready') {
      void reload();
    } else if (update.type === 'change') {
      traceChanged();
      if ((update.snapshot || state.error) && (state.error || update.seq > (state.snapshot?.seq ?? -1))) {
        void reload();
      }
    }
  }

  async function setMute(botId: string | undefined, muted: boolean) {
    if (state.savingMute) return { ok: false, code: 'BUS_BUSY' } as const;
    publish({ savingMute: true });
    const writingGeneration = generation;
    const result = await busRequest(() => api.setMute(botId ? { botId, muted } : { muted }));
    if (result.ok && generation === writingGeneration && state.snapshot) {
      snapshotRevision++;
      publish({ snapshot: { ...state.snapshot, mutes: result.mutes } });
    }
    publish({ savingMute: false });
    // Reconcile even when the server response was lost after a possible commit.
    void reload();
    return result;
  }

  function subscribe(listener: () => void) {
    listeners.add(listener);
    if (listeners.size === 1) {
      unsubscribe = api.onChange(notice);
      void reload();
    }
    return () => {
      listeners.delete(listener);
      if (listeners.size === 0) {
        unsubscribe?.();
        unsubscribe = undefined;
      }
    };
  }

  function subscribeTrace(listener: () => void) {
    traceListeners.add(listener);
    return () => { traceListeners.delete(listener); };
  }

  return { subscribe, getSnapshot: () => state, reload, setMute, subscribeTrace, getTraceSignal: () => traceSignal };
}
