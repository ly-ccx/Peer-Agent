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

/** The entity key prevents a late request or invalidated read from exposing the previous entity. */
export function useWorkspaceRead<T>(
  key: string,
  read: () => Promise<T>,
  subscribe?: (refresh: () => void) => () => void,
) {
  const [request, setRequest] = useState(0);
  const [state, setState] = useState<{ key: string; data?: T; error?: string }>({ key });
  useEffect(() => {
    let generation = 0;
    const refresh = async () => {
      const current = ++generation;
      try {
        const data = await read();
        if (generation === current) setState({ key, data });
      } catch (error) {
        if (generation === current) setState({ key, error: String(error) });
      }
    };
    const off = subscribe?.(refresh);
    void refresh();
    return () => {
      generation++;
      off?.();
    };
  }, [key, read, subscribe, request]);
  return { ...(state.key === key ? state : {}), refresh: () => setRequest((n) => n + 1) };
}
