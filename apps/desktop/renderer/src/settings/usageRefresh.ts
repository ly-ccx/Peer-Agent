import type { UnifiedUsageQuery, UnifiedUsageSnapshot } from '@peer-agent/protocol';

export const usageRefreshPollMs = 300;
export const usageRefreshPollLimit = 30;

/** A single provider refresh must not start local CLI probes unless the caller asked. */
export function usageRefreshQuery(params: UnifiedUsageQuery, official: boolean): UnifiedUsageQuery {
  if (!official) return params;
  const scoped = Boolean(params.filters?.groupId);
  return {
    ...params,
    refreshSubscription: true,
    refreshVendor: true,
    refreshRuntime: params.refreshRuntime ?? !scoped,
    forceRefresh: true,
  };
}

export function waitForUsageRefresh(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise(resolve => {
    if (signal?.aborted) {
      resolve();
      return;
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stop = () => {
      if (timer !== undefined) clearTimeout(timer);
      signal?.removeEventListener('abort', stop);
      resolve();
    };
    timer = setTimeout(stop, ms);
    signal?.addEventListener('abort', stop, { once: true });
  });
}

/** Publish the first snapshot immediately, then follow Core until its refresh settles. */
export async function readSettledUsageSnapshot(
  read: (query: UnifiedUsageQuery) => Promise<UnifiedUsageSnapshot>,
  params: UnifiedUsageQuery,
  official: boolean,
  control: {
    readonly isCurrent: () => boolean;
    readonly wait: (ms: number) => Promise<void>;
    readonly publish: (snapshot: UnifiedUsageSnapshot, settled: boolean) => void;
    readonly pollMs?: number;
    readonly pollLimit?: number;
  },
): Promise<void> {
  const pollMs = control.pollMs ?? usageRefreshPollMs;
  const pollLimit = control.pollLimit ?? usageRefreshPollLimit;
  let snapshot = await read(usageRefreshQuery(params, official));
  if (!control.isCurrent()) return;
  if (!snapshot.refreshInProgress) {
    control.publish(snapshot, true);
    return;
  }
  control.publish(snapshot, false);
  for (let attempt = 0; attempt < pollLimit; attempt += 1) {
    await control.wait(pollMs);
    if (!control.isCurrent()) return;
    snapshot = await read({ ...params, forceRefresh: false });
    if (!control.isCurrent()) return;
    if (!snapshot.refreshInProgress) {
      control.publish(snapshot, true);
      return;
    }
    control.publish(snapshot, false);
  }
  if (control.isCurrent()) control.publish(snapshot, true);
}
