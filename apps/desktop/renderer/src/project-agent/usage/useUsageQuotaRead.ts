import { useCallback, useEffect, useRef, useState } from 'react';
import type { LlmProviderConfigView, UnifiedUsageQuery } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { accountUsageViewIdentity } from '../../app/components/accountUsageIdentity';
import type { UsageRead } from '../../settings/unifiedUsage';
import type { ChannelUsage, UsagePeriod, UsageScope } from './usageQuotaModel';

// Pending IPC requests cannot be cancelled by the renderer. Keep their slots
// until they settle, including across close/reopen and rapid filter changes.
const inFlight = new Set<Promise<unknown>>();
const channelConcurrency = 4;
const vendors = new Set([
  'deepseek', 'moonshot', 'openrouter', 'kimi-coding-plan', 'glm-coding-plan-cn', 'glm-coding-plan-global',
  'minimax-cn', 'minimax-global', 'aliyun-bailian',
]);

export function groupUsageChannels(providers: readonly LlmProviderConfigView[]) {
  const groups = new Map<string, LlmProviderConfigView>();
  for (const provider of providers) {
    const groupId = provider.groupId || provider.id;
    if (!groups.has(groupId)) groups.set(groupId, provider);
  }
  return groups;
}

function canRead(provider: LlmProviderConfigView) {
  return provider.spendBudget?.enabled || provider.accountUsageRevision
    || provider.authMethod === 'oauth_chatgpt' || provider.authMethod === 'oauth_grok'
    || (provider.channelId !== undefined && vendors.has(provider.channelId));
}

export async function readUsageChannels(
  query: UnifiedUsageQuery,
  current: () => boolean,
  groupIds?: readonly string[],
  refresh: 'both' | 'vendor' = 'both',
) {
  const providers = groupUsageChannels(await clientApi.llmListProviders());
  const targets = [...providers].filter(([groupId, provider]) =>
    groupIds ? groupIds.includes(groupId) : canRead(provider));
  const channels = new Map<string, ChannelUsage>();
  let partial = false;
  let next = 0;

  async function worker() {
    while (current() && next < targets.length) {
      if (inFlight.size >= channelConcurrency) {
        await Promise.race([...inFlight].map(request => request.catch(() => undefined)));
        continue;
      }
      const [groupId, provider] = targets[next++]!;
      const request = clientApi.usageGetSnapshot({
        window: query.window, timezone: query.timezone,
        filters: { groupId, limit: 1 },
        refreshSubscription: refresh === 'both', refreshVendor: true,
      });
      inFlight.add(request);
      try {
        const snapshot = await request;
        channels.set(groupId, { groupId, provider, snapshot });
      } catch {
        partial = true;
      } finally {
        inFlight.delete(request);
      }
    }
  }
  await Promise.all(Array.from({ length: Math.min(channelConcurrency, targets.length) }, worker));
  if (!current() || !channels.size) return { channels: [], partial };

  // Main's renderer projection and Core use separate opaque revisions.
  // Core verifies its generation internally; compare the view identity before
  // and after the reads at the renderer boundary.
  const finalProviders = groupUsageChannels(await clientApi.llmListProviders());
  const verified = targets.flatMap(([groupId]) => {
    const entry = channels.get(groupId);
    return entry && accountUsageViewIdentity(finalProviders.get(groupId)) === accountUsageViewIdentity(entry.provider) ? [entry] : [];
  });
  return { channels: verified, partial: partial || verified.length !== channels.size };
}

type LocalLogs = NonNullable<UnifiedUsageQuery['localLogs']>;

export function useUsageQuotaRead(period: UsagePeriod, scope: UsageScope, logs: LocalLogs) {
  const sequence = useRef(0);
  const closed = useRef(false);
  const logsKey = logs.join(',');
  const key = `${period}/${logsKey}`;
  const [read, setRead] = useState<UsageRead & { key: string }>({ key, loading: true });
  const [accounts, setAccounts] = useState<{ channels: ChannelUsage[]; partial: boolean; loading: boolean }>({
    channels: [], partial: false, loading: true,
  });
  const [refreshSequence, setRefreshSequence] = useState(0);
  const manualRefresh = useRef(false);
  const refresh = useCallback(() => {
    manualRefresh.current = true;
    setRefreshSequence(value => value + 1);
  }, []);
  const invalidate = useCallback(() => {
    closed.current = true;
    sequence.current++;
  }, []);

  useEffect(() => {
    const onAccountChange = () => {
      sequence.current++;
      setRead(previous => ({ ...previous, stale: Boolean(previous.snapshot), loading: false }));
      setAccounts({ channels: [], partial: true, loading: false });
    };
    const authorized = clientApi.onLlmOAuthAuthorized(onAccountChange);
    const refreshed = clientApi.onLlmOAuthRefreshed(onAccountChange);
    return () => { authorized(); refreshed(); };
  }, []);

  useEffect(() => {
    if (closed.current) return;
    const request = ++sequence.current;
    const current = () => sequence.current === request;
    setRead(previous => ({ ...(previous.key === key ? previous : {}), key, loading: true }));
    setAccounts({ channels: [], partial: false, loading: true });
    const query: UnifiedUsageQuery = {
      window: period, timezone: Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC',
      localLogs: logsKey ? logsKey.split(',') as LocalLogs : [],
      includeDaily: true,
    };
    // Wait one microtask so a StrictMode setup/cleanup replay never sends IPC.
    queueMicrotask(() => {
      if (!current()) return;
      const params = manualRefresh.current ? { ...query, refreshSubscription: true, refreshVendor: true } : query;
      manualRefresh.current = false;
      void clientApi.usageGetSnapshot(params).then(snapshot => {
        if (current()) setRead({ key, snapshot });
      }, (error: unknown) => {
        if (current()) setRead(previous => ({
          key, snapshot: previous.snapshot, stale: Boolean(previous.snapshot),
          error: error instanceof Error ? error.message : String(error),
        }));
      });
      void readUsageChannels(query, current).then(result => {
        if (current()) setAccounts({ ...result, loading: false });
      }, () => {
        if (current()) setAccounts({ channels: [], partial: true, loading: false });
      });
    });
    return () => { sequence.current++; };
  }, [key, period, logsKey, scope, refreshSequence]);

  const currentRead: UsageRead = read.key === key ? read : { loading: true };
  return { read: currentRead, accounts, refresh, invalidate };
}
