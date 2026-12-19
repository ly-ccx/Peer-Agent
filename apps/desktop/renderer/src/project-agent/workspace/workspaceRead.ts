import { useEffect, useState } from 'react';
import type { IndexWindow } from '@peer-agent/protocol';

export async function collectPages<T>(
  read: (cursor?: string) => Promise<({ ok: true } & IndexWindow<T>) | { ok: false; code: string }>,
) {
  const rows: T[] = [];
  const seen = new Set<string>();
  let cursor: string | undefined;
  do {
    const result = await read(cursor);
    if (!result.ok) throw new Error(result.code);
    rows.push(...result.items);
    cursor = result.nextCursor ?? undefined;
    if (cursor && seen.has(cursor)) throw new Error('INVALID_CURSOR');
    if (cursor) seen.add(cursor);
  } while (cursor);
  return rows;
}

export interface WorkspaceReadOptions {
  readonly coalesceMs?: number;
}

/**
 * The entity key prevents a late request or invalidated read from exposing the previous entity.
 * Single-flight + trailing coalescing prevents bursts of change notifications from flooding IPC.
 */
export function useWorkspaceRead<T>(
  key: string,
  read: () => Promise<T>,
  subscribe?: (refresh: () => void) => () => void,
  options?: WorkspaceReadOptions,
) {
  const coalesceMs = options?.coalesceMs ?? 0;
  const [request, setRequest] = useState(0);
  const [state, setState] = useState<{ key: string; data?: T; error?: string }>({ key });
  useEffect(() => {
    let active = true;
    let inFlight = false;
    let pending = false;
    let timer: ReturnType<typeof setTimeout> | null = null;

    const run = async () => {
      if (!active) return;
      if (inFlight) {
        pending = true;
        return;
      }
      inFlight = true;
      try {
        const data = await read();
        if (active) setState({ key, data });
      } catch (error) {
        if (active) setState({ key, error: String(error) });
      } finally {
        inFlight = false;
        if (active && pending) {
          pending = false;
          if (coalesceMs > 0) {
            if (!timer) {
              timer = setTimeout(() => {
                timer = null;
                void run();
              }, coalesceMs);
            }
          } else {
            void run();
          }
        }
      }
    };

    const schedule = () => {
      if (!active) return;
      if (inFlight) {
        pending = true;
        return;
      }
      if (coalesceMs > 0) {
        if (timer) return;
        timer = setTimeout(() => {
          timer = null;
          void run();
        }, coalesceMs);
        return;
      }
      void run();
    };

    const off = subscribe?.(schedule);
    void run();
    return () => {
      active = false;
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
      off?.();
    };
  }, [key, read, subscribe, request, coalesceMs]);
  return { ...(state.key === key ? state : {}), refresh: () => setRequest((n) => n + 1) };
}
