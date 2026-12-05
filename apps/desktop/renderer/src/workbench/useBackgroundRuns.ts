import { useCallback, useEffect, useRef, useState } from 'react';
import type { ManagedShellTask } from '@peer-agent/protocol';
import { clientApi } from '../clientApi';

/** One reader shared by the open monitor and its run details. */
export function useBackgroundRuns() {
  const [snapshot, setSnapshot] = useState<readonly ManagedShellTask[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const mounted = useRef(false);
  const inFlight = useRef<Promise<void> | null>(null);
  const reload = useCallback((): Promise<void> => {
    if (inFlight.current) return inFlight.current;
    const request = (async () => {
      try {
        const tasks = await clientApi.listShellTasks();
        if (mounted.current) { setSnapshot(tasks); setError(null); }
      } catch (err) {
        if (mounted.current) setError(err instanceof Error ? err.message : String(err));
      }
    })();
    inFlight.current = request;
    void request.finally(() => { inFlight.current = null; });
    return request;
  }, []);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const observe = useCallback(() => {
    let timer: number | undefined;
    const sync = () => {
      window.clearInterval(timer);
      if (document.hidden) return;
      void reload();
      timer = window.setInterval(() => void reload(), 2500);
    };
    document.addEventListener('visibilitychange', sync);
    sync();
    return () => {
      document.removeEventListener('visibilitychange', sync);
      window.clearInterval(timer);
    };
  }, [reload]);
  return { snapshot, error, reload, observe };
}
