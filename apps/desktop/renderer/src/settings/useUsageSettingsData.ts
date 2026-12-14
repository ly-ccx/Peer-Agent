import { useEffect, useRef, useState } from 'react';
import type { LlmProviderConfigView, UnifiedUsageQuery, UnifiedUsageSnapshot } from '@peer-agent/protocol';
import { accountUsageViewIdentity } from '../app/components/accountUsageIdentity';
import { useChannelSpendBudgets } from '../app/hooks/useChannelSpendBudgets';
import { clientApi } from '../clientApi';
import { groupUsageChannels, readUsageChannels } from '../project-agent/usage/useUsageQuotaRead';
import type { ChannelUsage } from '../project-agent/usage/usageQuotaModel';
import { useLocalUsageLogsOptIn, useUnifiedUsage } from './unifiedUsage';

import type { UsageEngine } from './UsageAttribution';

type Choice = { value: string; label: string };

export function usageChannelRuntime(provider: LlmProviderConfigView): UsageEngine {
  if (provider.channelId === 'codex' || provider.authMethod === 'oauth_chatgpt') return 'codex';
  if (provider.channelId === 'claude-code') return 'claude_code';
  if (provider.channelId === 'antigravity' || provider.channelId === 'antigravity-acp') return 'antigravity';
  return 'peer';
}

export function useUsageSettingsData(window: UnifiedUsageQuery['window'], runtime: UsageEngine | '', bot: string, group: string, includeMonth: boolean) {
  const logs = useLocalUsageLogsOptIn();
  const [bots, setBots] = useState<Choice[]>([]);
  const [providers, setProviders] = useState<readonly LlmProviderConfigView[]>([]);
  const [official, setOfficial] = useState<ChannelUsage[]>([]);
  const [officialPending, setOfficialPending] = useState(false);
  const [officialFailed, setOfficialFailed] = useState(false);
  const [directoryFailed, setDirectoryFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  const [refreshSequence, setRefreshSequence] = useState(0);
  const [runtimeSnapshot, setRuntimeSnapshot] = useState<UnifiedUsageSnapshot | undefined>();
  const officialTicket = useRef(0);
  const officialLock = useRef(false);
  const channels = [...groupUsageChannels(providers).values()];
  const { views: budgets, reload: reloadBudget } = useChannelSpendBudgets(providers);
  const timezone = Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  const query: UnifiedUsageQuery = {
    window, timezone, filters: { runtimeKind: runtime || undefined, botId: bot || undefined, groupId: group || undefined, limit: 1 },
    localLogs: logs, includeActivity: true,
  };
  const identity = JSON.stringify([revision, accountUsageViewIdentity(channels.find(channel =>
    (channel.groupId || channel.id) === group))]);
  const { read } = useUnifiedUsage(query, identity, true, refreshSequence);
  useEffect(() => {
    let cancelled = false;
    void clientApi.usageGetSnapshot({
      timezone, includeLocalLedger: false, refreshRuntime: true, forceRefresh: refreshSequence > 0,
    }).then(snapshot => {
      if (!cancelled) setRuntimeSnapshot(snapshot);
    }).catch(() => {
      if (!cancelled && refreshSequence === 0) setRuntimeSnapshot(undefined);
    });
    return () => { cancelled = true; };
  }, [timezone, refreshSequence]);
  const { read: month } = useUnifiedUsage({ ...query, window: 'monthly', localLogs: [] }, identity,
    includeMonth && window !== 'monthly', refreshSequence);

  useEffect(() => {
    const invalidate = () => {
      officialTicket.current++;
      officialLock.current = false;
      setOfficial([]);
      setOfficialPending(false);
      setOfficialFailed(false);
      setRevision(value => value + 1);
    };
    const authorized = clientApi.onLlmOAuthAuthorized(invalidate);
    const refreshed = clientApi.onLlmOAuthRefreshed(invalidate);
    return () => { officialTicket.current++; authorized(); refreshed(); };
  }, []);

  useEffect(() => {
    let active = true;
    setDirectoryFailed(false);
    void clientApi.projectAgentList().then(result => {
      if (!active) return;
      if (result.ok) setBots((result.items ?? []).map(item => ({ value: item.workspaceId, label: item.profile.displayName })));
      else setDirectoryFailed(true);
    }).catch(() => { if (active) setDirectoryFailed(true); });
    void clientApi.llmListProviders().then(result => {
      if (active) setProviders(result);
    }).catch(() => { if (active) setDirectoryFailed(true); });
    return () => { active = false; };
  }, [revision, refreshSequence]);

  const refreshOfficial = async (groupIds: readonly string[], kind: 'both' | 'vendor' = 'both') => {
    if (officialLock.current) return;
    const ticket = ++officialTicket.current;
    const current = () => officialTicket.current === ticket;
    officialLock.current = true;
    setOfficialPending(true);
    setOfficialFailed(false);
    try {
      const result = await readUsageChannels({ timezone }, current, groupIds, kind);
      if (!current()) return;
      setOfficial(previous => {
        const updated = new Map(previous.map(item => [item.groupId, item]));
        for (const id of groupIds) updated.delete(id);
        for (const item of result.channels) {
          const before = previous.find(channel => channel.groupId === item.groupId);
          const sameAccount = before?.snapshot.account && item.snapshot.account
            && accountUsageViewIdentity(before.provider) === accountUsageViewIdentity(item.provider)
            && before.snapshot.account.accountScope === item.snapshot.account.accountScope
            && before.snapshot.account.accountUsageRevision === item.snapshot.account.accountUsageRevision;
          const subscription = sameAccount && kind === 'vendor' && before.snapshot.l3.source === 'official_subscription'
            ? before.snapshot.l3 : undefined;
          updated.set(item.groupId, subscription ? { ...item, snapshot: { ...item.snapshot,
            l3: { ...subscription, vendor: item.snapshot.l3.status === 'observed'
              ? { observedAt: typeof item.snapshot.l3.observedAt === 'string' ? item.snapshot.l3.observedAt : undefined,
                windows: item.snapshot.l3.windows ?? [] } : undefined },
          } } : item);
        }
        return [...updated.values()];
      });
      setOfficialFailed(result.partial);
    } catch {
      if (current()) { setOfficial([]); setOfficialFailed(true); }
    } finally {
      if (current()) {
        officialLock.current = false;
        setOfficialPending(false);
      }
    }
  };
  const currentOfficial = official.filter(item => accountUsageViewIdentity(item.provider) ===
    accountUsageViewIdentity(channels.find(channel => (channel.groupId || channel.id) === item.groupId)));
  return {
    read, query, identity, month: window === 'monthly' ? read.snapshot?.activity : month.snapshot?.activity,
    bots, providers, channels, budgets, reloadBudget, directoryFailed, official: currentOfficial, officialFailed, officialPending,
    runtimeSnapshot,
    refresh: () => {
      setRefreshSequence(value => value + 1);
      const ids = channels.filter(provider => provider.spendBudget?.enabled || provider.apiKeyConfigured
        || provider.authMethod === 'oauth_chatgpt' || provider.authMethod === 'oauth_grok')
        .map(provider => provider.groupId || provider.id);
      if (ids.length) void refreshOfficial(ids, 'both');
    }, refreshOfficial,
  };
}
