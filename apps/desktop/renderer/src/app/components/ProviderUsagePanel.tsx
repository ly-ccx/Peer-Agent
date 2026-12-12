import { useCallback, useEffect, useRef, useState } from 'react';
import type { LlmProviderConfigView, LlmSubscriptionQuota } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import type { useChannelSpendBudgets } from '../hooks/useChannelSpendBudgets';
import { AccountUsageDetails } from './AccountUsageDetails';
import { ChannelSpendBudget } from './ChannelSpendBudget';
import { accountUsageViewIdentity, currentAccountUsage } from './accountUsageIdentity';
import { accountUsageRefreshFailed } from './accountUsageRefresh';
import { observeAccountUsageRequest } from './accountUsageRequest';
import { createAccountUsageRequestOrder } from './accountUsageRequestOrder';
import { isOAuthMethod } from './llmSubscriptionQuota';

type AccountObservation = { provider: LlmProviderConfigView; quota?: LlmSubscriptionQuota; loading: boolean };

export function useProviderUsage(providers: readonly LlmProviderConfigView[], selected: LlmProviderConfigView | undefined) {
  const [observations, setObservations] = useState<Record<string, AccountObservation>>({});
  const requests = useRef(createAccountUsageRequestOrder());
  const latest = useRef(providers);
  latest.current = providers;

  const load = useCallback(async (id: string, force: boolean) => {
    const provider = latest.current.find(item => item.id === id);
    if (!provider) return;
    const identity = accountUsageViewIdentity(provider);
    const ticket = requests.current.begin(id);
    const current = () => ticket.current() && identity === accountUsageViewIdentity(latest.current.find(item => item.id === id));
    const update = (next: (previous?: LlmSubscriptionQuota) => LlmSubscriptionQuota | undefined, loading: boolean) =>
      setObservations(previous => {
        if (!current()) return previous;
        const quota = accountUsageViewIdentity(previous[id]?.provider) === identity ? previous[id]?.quota : undefined;
        return { ...previous, [id]: { provider, quota: next(quota), loading } };
      });
    update(quota => quota, true);
    await observeAccountUsageRequest(
      () => clientApi.llmGetSubscriptionQuota({ id, force }),
      current,
      result => update(() => result, false),
      () => update(previous => accountUsageRefreshFailed(previous, provider.accountUsageRevision), false),
    );
    ticket.finish();
  }, []);

  const signedOut = !!selected && isOAuthMethod(selected.authMethod) && selected.oauthStatus?.status !== 'connected';
  const id = selected?.id;
  const observation = id ? observations[id] : undefined;
  const view = accountUsageViewIdentity(observation?.provider) === accountUsageViewIdentity(selected) ? observation : undefined;
  useEffect(() => {
    // The main-process account adapter decides which vendors can be queried.
    // Unsupported channels still return their local ledger, through the same read.
    if (id && !signedOut && !view) void load(id, false);
  }, [id, signedOut, view, load]);

  return {
    quota: selected && currentAccountUsage(view?.quota, selected),
    loading: view?.loading ?? Boolean(id && !signedOut),
    refresh: () => { if (id && !signedOut) void load(id, true); },
  };
}

export function ProviderUsagePanel({ provider, groupId, zh, budgets, usage }: {
  provider: LlmProviderConfigView;
  groupId: string;
  zh: boolean;
  budgets: ReturnType<typeof useChannelSpendBudgets>;
  usage: ReturnType<typeof useProviderUsage>;
}) {
  const view = budgets.views[groupId];
  const gemini = provider.channelId === 'google-ai' && provider.authMethod === 'api_key';
  return <AccountUsageDetails groupId={groupId} accountIdentity={accountUsageViewIdentity(provider)}
    providerName={provider.name} channelId={provider.channelId}
    quota={usage.quota} loading={usage.loading} zh={zh} onRefresh={usage.refresh}
    budget={gemini || provider.spendBudget || view?.localBudget
      ? <ChannelSpendBudget groupId={groupId} selectedGroup={groupId} onSelectGroup={() => {}} gemini={gemini}
          view={view} zh={zh} reload={budgets.reload} />
      : null}
  />;
}
