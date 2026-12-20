import type { FinalizationState } from '@peer-agent/protocol';

/** One catch-up read per deadline, even when another snapshot arrives during the grace period. */
export function finalizationRefresh(request: () => void, page: Pick<Document, 'hidden' | 'addEventListener' | 'removeEventListener'>) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let deadline: number | undefined;
  let active = false;
  const reveal = () => { if (active && !page.hidden) request(); };
  page.addEventListener('visibilitychange', reveal);
  return {
    update(state?: FinalizationState) {
      active = state?.kind === 'queued' || state?.kind === 'running';
      const next = state?.kind === 'queued' ? state.nextAttemptAt ?? undefined : undefined;
      if (next === deadline) return;
      clearTimeout(timer);
      deadline = next;
      if (next === undefined || !Number.isSafeInteger(next)) return;
      const delay = next - Date.now();
      if (delay > 0 && delay <= 2_147_483_647 - 1500) timer = setTimeout(request, delay + 1500);
    },
    stop() {
      clearTimeout(timer);
      page.removeEventListener('visibilitychange', reveal);
    },
  };
}
