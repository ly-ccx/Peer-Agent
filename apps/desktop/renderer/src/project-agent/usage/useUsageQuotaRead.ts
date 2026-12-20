import { useEffect, useMemo, useRef, useSyncExternalStore } from 'react';
import type { LlmProviderConfigView, UnifiedUsageQuery, UnifiedUsageSnapshot } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { accountUsageViewIdentity } from '../../app/components/accountUsageIdentity';
import type { UsageRead } from '../../settings/unifiedUsage';
import { timestamp, type ChannelUsage, type UsagePeriod } from './usageQuotaModel';

const channelConcurrency = 4;
const cacheTtl = 60_000;
const failureTtl = 12_000;
const inFlight = new Set<Promise<unknown>>();
const vendors = new Set([
  'deepseek', 'moonshot', 'openrouter', 'kimi-coding-plan', 'glm-coding-plan-cn', 'glm-coding-plan-global',
  'minimax-cn', 'minimax-global', 'aliyun-bailian', 'opencode-go', 'opencode-go-openai', 'opencode-go-anthropic',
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
  return provider.spendBudget?.enabled || provider.apiKeyConfigured
    || provider.authMethod === 'oauth_chatgpt' || provider.authMethod === 'oauth_grok';
}

export type ChannelStatus = 'ok' | 'unsupported' | 'auth_expired' | 'oauth_refresh_pending' | 'timeout' | 'lock_busy' | 'network_error' | 'identity_changed' | 'rate_limited';
type Target = readonly [groupId: string, provider: LlmProviderConfigView];
type Outcome = { readonly groupId: string; readonly name: string; readonly status: ChannelStatus; readonly at: number; readonly reading?: boolean };
const quiet = new Set<ChannelStatus>(['ok', 'unsupported']);
export function channelFailed(outcome: Outcome) { return !quiet.has(outcome.status); }

export function classifyUsageReason(code: string): ChannelStatus | undefined {
  if (/account_changed|identity_changed/.test(code)) return 'identity_changed';
  if (/oauth_refresh_pending/.test(code)) return 'oauth_refresh_pending';
  if (/lock_busy|STORE_LOCK_BUSY/.test(code)) return 'lock_busy';
  if (/timeout|timed out|deadline/i.test(code)) return 'timeout';
  if (/auth_expired|\b(401|403)\b/.test(code)) return 'auth_expired';
  if (/rate_limited|\b429\b/.test(code)) return 'rate_limited';
  if (/unavailable|network_error|invalid_vendor_response|unsupported_vendor_observation/.test(code)) return 'network_error';
  return undefined;
}

const reason = classifyUsageReason;

export function channelSnapshotStatus(snapshot: UnifiedUsageSnapshot, provider: LlmProviderConfigView): ChannelStatus {
  const l3 = snapshot.l3;
  const vendor = snapshot.l4.vendor;
  if (provider.authMethod === 'oauth_chatgpt' || provider.authMethod === 'oauth_grok') {
    if (l3.refreshFailure) return reason(l3.refreshFailure) ?? 'network_error';
    if (l3.status === 'observed') return 'ok';
    return l3.missingReason === 'subscription_unavailable' ? 'auth_expired'
      : reason(l3.missingReason ?? '') ?? 'network_error';
  }
  if (vendor?.refreshFailure) return reason(vendor.refreshFailure) ?? 'network_error';
  if (l3.status === 'observed' || vendor?.status === 'observed') return 'ok';
  if (vendor?.missingReason === 'endpoint_not_supported'
      || (!vendor && !vendors.has(provider.channelId ?? ''))) return 'unsupported';
  return reason(vendor?.missingReason ?? '') ?? 'network_error';
}

const snapshotStatus = channelSnapshotStatus;

type ReadResult = { outcome: Outcome; channel?: ChannelUsage };
let directoryRequest: Promise<Map<string, LlmProviderConfigView>> | undefined;
function readDirectory() {
  directoryRequest ??= clientApi.llmListProviders().then(groupUsageChannels).finally(() => { directoryRequest = undefined; });
  return directoryRequest;
}

async function takeChannel(
  query: UnifiedUsageQuery, [groupId, provider]: Target, current: () => boolean,
  refresh: 'both' | 'vendor', update: (result: ReadResult) => void,
) {
  const outcome = (status: ChannelStatus, reading?: boolean): Outcome => ({
    groupId, name: provider.name, status, at: Date.now(), reading,
  });
  let force = query.forceRefresh;
  try {
    while (current()) {
      while (current() && inFlight.size >= channelConcurrency) {
        await Promise.race([...inFlight].map(request => request.catch(() => undefined)));
      }
      if (!current()) return;
      const request = clientApi.usageGetSnapshot({
        window: query.window, timezone: query.timezone, filters: { groupId, limit: 1 },
        includeLocalLedger: false, refreshSubscription: refresh === 'both', refreshVendor: true,
        refreshRuntime: false, forceRefresh: force,
      });
      inFlight.add(request);
      let snapshot;
      try { snapshot = await request; } finally { inFlight.delete(request); }
      if (!current()) return;
      // Main and Core issue their own opaque revisions. Recheck the Main
      // projection for this group before publishing its Core observation.
      const providers = await readDirectory();
      if (!current()) return;
      if (accountUsageViewIdentity(providers.get(groupId)) !== accountUsageViewIdentity(provider)) {
        update({ outcome: outcome('identity_changed') });
        return;
      }
      update({ outcome: outcome(snapshotStatus(snapshot, provider), snapshot.refreshInProgress),
        channel: { groupId, provider, snapshot } });
      if (!snapshot.refreshInProgress) return;
      // The Core already owns this refresh. Observe its settlement without
      // reissuing a force request or occupying a fan-out slot while waiting.
      force = false;
      await new Promise(resolve => window.setTimeout(resolve, 300));
    }
  } catch (error) {
    if (current()) update({ outcome: outcome(reason(error instanceof Error ? error.message : '') ?? 'network_error') });
  }
}

async function readTargets(
  query: UnifiedUsageQuery, current: () => boolean, targets: readonly Target[],
  refresh: 'both' | 'vendor', update: (result: ReadResult) => void,
) {
  await Promise.all(targets.map(target => takeChannel(query, target, current, refresh, update)));
}

/** The settings page keeps its existing summary and explicit refresh semantics. */
export async function readUsageChannels(
  query: UnifiedUsageQuery, current: () => boolean, groupIds?: readonly string[], refresh: 'both' | 'vendor' = 'both',
) {
  const providers = await readDirectory();
  const targets = [...providers].filter(([id, provider]) => groupIds ? groupIds.includes(id) : canRead(provider));
  const results = new Map<string, ReadResult>();
  await readTargets({ ...query, forceRefresh: true }, current, targets, refresh,
    result => results.set(result.outcome.groupId, result));
  const ordered = targets.flatMap(([id]) => results.get(id) ?? []);
  return { channels: ordered.flatMap(result => result.channel ?? []), partial: ordered.some(result => channelFailed(result.outcome)) };
}

type EntryState = { read: UsageRead; accounts: {
  channels: ChannelUsage[]; outcomes: Outcome[]; loading: boolean; hasApi: boolean; directoryFailed?: boolean;
} };
type LocalLogs = NonNullable<UnifiedUsageQuery['localLogs']>;

class UsageReadEntry {
  private clients = new Set<() => void>();
  private ticket = 0;
  private localAt = 0;
  private targetExpiry = new Map<string, number>();
  private pending = new Set<string>();
  private state: EntryState;

  constructor(private query: UnifiedUsageQuery, private providers: readonly LlmProviderConfigView[]) {
    this.state = { read: { loading: true }, accounts: {
      channels: [], outcomes: [], loading: true, hasApi: this.hasApi(providers),
    } };
  }

  get = () => this.state;
  subscribe = (listener: () => void) => {
    this.clients.add(listener);
    return () => {
      this.clients.delete(listener);
      if (this.clients.size === 0) this.cancel();
    };
  };

  cancel() { this.ticket++; this.pending.clear(); }

  clearIdentity() {
    this.targetExpiry.clear();
    this.localAt = 0;
    this.publish({ ...this.state, accounts: { ...this.state.accounts,
      channels: [], outcomes: [], loading: true,
    } });
    void this.load();
  }

  private hasApi(providers: Iterable<LlmProviderConfigView>) {
    return [...providers].some(provider => provider.authMethod === 'api_key' && canRead(provider));
  }

  private publish(state: EntryState) {
    this.state = state;
    this.clients.forEach(listener => listener());
  }

  load = async (force = false, retryId?: string) => {
    if (this.clients.size === 0) return;
    const ticket = this.ticket;
    const current = () => ticket === this.ticket && this.clients.size > 0;
    const updateAccounts = (accounts: Partial<EntryState['accounts']>) =>
      this.publish({ ...this.state, accounts: { ...this.state.accounts, ...accounts } });
    const localNeeded = !retryId && (force || Date.now() >= this.localAt);
    if (localNeeded) {
      this.publish({ ...this.state, read: { ...this.state.read, loading: true } });
      void clientApi.usageGetSnapshot({ ...this.query, forceRefresh: force, refreshRuntime: true }).then(snapshot => {
        if (!current()) return;
        this.localAt = Date.now() + cacheTtl;
        this.publish({ ...this.state, read: { snapshot } });
      }, () => {
        if (!current()) return;
        this.localAt = Date.now() + failureTtl;
        const { snapshot } = this.state.read;
        this.publish({ ...this.state, read: { snapshot, stale: Boolean(snapshot), error: 'usage_unavailable' } });
      });
    }
    try {
      const directory = await readDirectory();
      if (!current()) return;
      const targets = [...directory].filter(([, provider]) => canRead(provider));
      const ids = targets.map(([id]) => id);
      const results = new Map(this.state.accounts.channels.map(channel => [channel.groupId, channel]));
      const outcomes = new Map(this.state.accounts.outcomes.map(outcome => [outcome.groupId, outcome]));
      for (const [id, provider] of targets) {
        const previous = results.get(id)?.provider
          ?? this.providers.find(item => (item.groupId || item.id) === id);
        if (accountUsageViewIdentity(previous) !== accountUsageViewIdentity(provider)) {
          results.delete(id);
          outcomes.delete(id);
          this.targetExpiry.delete(id);
        }
      }
      const due = targets.filter(([id]) => !this.pending.has(id)
        && (retryId ? retryId === id : force || Date.now() >= (this.targetExpiry.get(id) ?? 0)));
      for (const [id] of due) this.pending.add(id);
      const publishChannels = (channels: ReadonlyMap<string, ChannelUsage>, statuses: ReadonlyMap<string, Outcome>) =>
        updateAccounts({
          channels: ids.flatMap(id => channels.get(id) ?? []), outcomes: ids.flatMap(id => statuses.get(id) ?? []),
          hasApi: this.hasApi(directory.values()), loading: this.pending.size > 0, directoryFailed: false,
        });
      for (const [id] of due) {
        const previous = outcomes.get(id);
        if (previous) outcomes.set(id, { ...previous, reading: true });
      }
      publishChannels(results, outcomes);
      await readTargets({ ...this.query, forceRefresh: force }, current, due, 'both', ({ outcome, channel }) => {
        const { groupId, status, at, reading } = outcome;
        const results = new Map(this.state.accounts.channels.map(channel => [channel.groupId, channel]));
        const outcomes = new Map(this.state.accounts.outcomes.map(outcome => [outcome.groupId, outcome]));
        outcomes.set(groupId, outcome);
        if (channel) results.set(groupId, channel);
        else if (status === 'identity_changed') results.delete(groupId);
        else {
          const previous = results.get(groupId);
          if (previous) results.set(groupId, { ...previous, snapshot: { ...previous.snapshot,
            l3: { ...previous.snapshot.l3, freshness: 'stale' },
            l4: { ...previous.snapshot.l4, vendor: previous.snapshot.l4.vendor && { ...previous.snapshot.l4.vendor, freshness: 'stale' } },
            quotaChannels: previous.snapshot.quotaChannels?.map(entry => ({ ...entry, freshness: 'stale', refreshFailure: status })),
          } });
        }
        if (!reading) {
          this.pending.delete(groupId);
          const observed = channel ?? results.get(groupId);
          const resets = [
            ...[observed?.snapshot.l3.windows, observed?.snapshot.l3.vendor?.windows].flatMap(windows =>
              windows?.flatMap(item => {
                const nested = item.window;
                const source = nested !== null && typeof nested === 'object' && !Array.isArray(nested)
                  ? nested as Readonly<Record<string, unknown>>
                  : item;
                const raw = source.reset ?? source.resetsAt;
                const reset = timestamp(typeof raw === 'number' || typeof raw === 'string' ? raw : undefined);
                return Number.isFinite(reset) ? [reset] : [];
              }) ?? []),
            ...observed?.snapshot.quotaChannels?.flatMap(entry => entry.windows.flatMap(window => {
              const reset = timestamp(window.resetsAt ?? window.reset);
              return Number.isFinite(reset) ? [reset] : [];
            })) ?? [],
          ];
          this.targetExpiry.set(groupId, Math.min(at + (channelFailed(outcome) ? failureTtl : cacheTtl), ...resets));
        }
        publishChannels(results, outcomes);
      });
    } catch {
      if (current()) updateAccounts({ loading: this.pending.size > 0, directoryFailed: true });
    }
  };
}

const entries = new Map<string, UsageReadEntry>();
export function useUsageQuotaRead(period: UsagePeriod, logs: LocalLogs, providers: readonly LlmProviderConfigView[]) {
  const closed = useRef(false);
  const identity = JSON.stringify([...groupUsageChannels(providers)].map(([id, item]) =>
    [id, accountUsageViewIdentity(item), item.apiKeyConfigured, item.name, item.spendBudget]));
  const timezone = Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  const key = JSON.stringify([period, timezone, logs, identity]);
  const entry = useMemo(() => {
    const cached = entries.get(key);
    if (cached) return cached;
    const created = new UsageReadEntry({ window: period, timezone, localLogs: logs, includeDaily: true }, providers);
    entries.set(key, created);
    if (entries.size > 24) entries.delete(entries.keys().next().value!);
    return created;
  }, [key, period, timezone, logs, providers]);
  const state = useSyncExternalStore(entry.subscribe, entry.get);
  useEffect(() => {
    // The synchronous cache read above is safe across StrictMode replays.
    let active = true;
    queueMicrotask(() => { if (active && !closed.current) void entry.load(); });
    return () => { active = false; };
  }, [entry]);
  useEffect(() => {
    const invalidate = () => {
      entries.clear();
      entry.cancel();
      if (!closed.current) entry.clearIdentity();
    };
    const authorized = clientApi.onLlmOAuthAuthorized(invalidate);
    const refreshed = clientApi.onLlmOAuthRefreshed(invalidate);
    return () => { authorized(); refreshed(); };
  }, [entry]);
  return {
    ...state, refresh: () => { if (!closed.current) void entry.load(true); },
    retry: (id: string) => { if (!closed.current) void entry.load(true, id); },
    invalidate: () => { closed.current = true; entry.cancel(); },
  };
}
