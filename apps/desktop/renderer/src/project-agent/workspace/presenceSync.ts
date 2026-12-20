import type { PresenceChanged, PresenceSnapshot } from '@peer-agent/protocol';

export const DIRECTORY_COALESCE_MS = 40;
export const PRESENCE_FULL_REFRESH_THRESHOLD = 40;

export type PresenceSnapshotResponse =
  | { readonly ok: true; readonly serverGeneration: string; readonly snapshots: readonly PresenceSnapshot[] }
  | { readonly ok: false; readonly code: string };

export interface PresenceSyncState {
  readonly data?: Map<string, PresenceSnapshot>;
  readonly error?: string;
}

/**
 * Single-flight, burst-coalesced presence controller.
 * - Initial load performs one full `presence.snapshot({})`.
 * - Subsequent `presence.changed` events are debounced and fetched incrementally
 *   via `presence.snapshot({ entityIds })` unless the server generation changed
 *   or a large burst warrants a single full snapshot.
 * - At most one `presence.snapshot` RPC is ever in flight at a time.
 */
export function startPresenceSync(options: {
  readonly fetchSnapshot: (params: { entityIds?: string[] }) => Promise<PresenceSnapshotResponse>;
  readonly subscribe: (callback: (update: PresenceChanged) => void) => () => void;
  readonly onState: (state: PresenceSyncState) => void;
  readonly coalesceMs?: number;
}) {
  const coalesceMs = options.coalesceMs ?? DIRECTORY_COALESCE_MS;
  let active = true;
  let inFlight = false;
  let loaded = false;
  let needsFull = true;
  let serverGeneration: string | null = null;
  let current = new Map<string, PresenceSnapshot>();
  const dirtyIds = new Set<string>();
  let timer: ReturnType<typeof setTimeout> | null = null;

  const keyOf = (item: Pick<PresenceSnapshot, 'entityKind' | 'entityId'>) =>
    `${item.entityKind}:${item.entityId}`;

  const scheduleFlush = () => {
    if (!active || inFlight || timer) return;
    if (!needsFull && dirtyIds.size === 0) return;
    timer = setTimeout(() => {
      timer = null;
      void flush();
    }, coalesceMs);
  };

  const flush = async () => {
    if (!active || inFlight) return;
    if (!needsFull && dirtyIds.size === 0) return;

    const full = needsFull || !loaded || dirtyIds.size >= PRESENCE_FULL_REFRESH_THRESHOLD;
    let batch: string[] = [];
    if (full) {
      needsFull = false;
      dirtyIds.clear();
    } else {
      batch = [...dirtyIds];
      dirtyIds.clear();
    }

    inFlight = true;
    try {
      const result = await options.fetchSnapshot(full ? {} : { entityIds: batch });
      if (!active) return;
      if (!result.ok) throw new Error(result.code);
      const nextGeneration = result.serverGeneration || null;
      if (!full && serverGeneration && nextGeneration && nextGeneration !== serverGeneration) {
        serverGeneration = nextGeneration;
        needsFull = true;
      } else if (full) {
        loaded = true;
        serverGeneration = nextGeneration;
        current = new Map(result.snapshots.map((item) => [keyOf(item), item]));
        options.onState({ data: current });
      } else {
        loaded = true;
        if (nextGeneration) serverGeneration = nextGeneration;
        const next = new Map(current);
        const batchSet = new Set(batch);
        for (const [entryKey, entry] of next) {
          if (batchSet.has(entry.entityId)) next.delete(entryKey);
        }
        for (const item of result.snapshots) {
          next.set(keyOf(item), item);
        }
        current = next;
        options.onState({ data: current });
      }
    } catch (error) {
      if (active) {
        options.onState({ data: loaded ? current : undefined, error: String(error) });
      }
    } finally {
      inFlight = false;
      if (active && (needsFull || dirtyIds.size > 0)) {
        scheduleFlush();
      }
    }
  };

  const off = options.subscribe((update) => {
    if (!active) return;
    const entityId = typeof update?.entityId === 'string' ? update.entityId.trim() : '';
    const updateGen = typeof update?.serverGeneration === 'string' && update.serverGeneration
      ? update.serverGeneration
      : null;
    if (!loaded || !entityId || (serverGeneration && updateGen && updateGen !== serverGeneration)) {
      needsFull = true;
    } else {
      dirtyIds.add(entityId);
      if (dirtyIds.size >= PRESENCE_FULL_REFRESH_THRESHOLD) {
        needsFull = true;
        dirtyIds.clear();
      }
    }
    if (!inFlight) scheduleFlush();
  });

  void flush();

  return () => {
    active = false;
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
    off();
  };
}
