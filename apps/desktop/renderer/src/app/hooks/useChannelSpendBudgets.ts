import { useCallback, useEffect, useRef, useState } from 'react';
import type { ChannelBudgetView, LlmProviderConfigView } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';

export function useChannelSpendBudgets(providers: readonly LlmProviderConfigView[]) {
  const [views, setViews] = useState<Record<string, ChannelBudgetView>>({});
  const active = useRef(true);
  const requests = useRef(new Map<string, number>());
  const key = JSON.stringify([...new Set(providers.filter(p => p.authMethod === 'api_key' &&
    (p.channelId === 'google-ai' || p.spendBudget)).map(p => p.groupId || p.id))].sort());
  const reload = useCallback(async (groupId: string) => {
    const ticket = (requests.current.get(groupId) ?? 0) + 1;
    requests.current.set(groupId, ticket);
    const view = await clientApi.usageGetChannelBudget({ groupId });
    if (active.current && requests.current.get(groupId) === ticket) {
      setViews(previous => ({ ...previous, [groupId]: view }));
    }
    return view;
  }, []);
  useEffect(() => {
    active.current = true;
    const load = () => {
      for (const id of JSON.parse(key) as string[]) void reload(id).catch(() => {});
    };
    load();
    const timer = window.setInterval(load, 30_000);
    window.addEventListener('focus', load);
    return () => { window.clearInterval(timer); window.removeEventListener('focus', load); };
  }, [key, reload]);
  useEffect(() => () => { active.current = false; }, []);
  return { views, reload };
}
