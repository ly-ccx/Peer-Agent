import { createContext, useContext, useLayoutEffect, useMemo, useSyncExternalStore } from 'react';
import { botSwitchViewCache, directConversationViewCache, type BotSwitchSections, type BotSwitchSlot } from './botSwitchViewCache';

export const BotSwitchScope = createContext<BotSwitchSlot | null>(null);
const emptySubscribe = () => () => {};
const emptyGeneration = () => 0;

export function useSelectedBotSwitchView(workspaceId: string | null, conversationId: string | undefined, separateThread = false) {
  const cache = separateThread ? directConversationViewCache : botSwitchViewCache;
  const slot = useMemo(() => {
    if (!workspaceId) return null;
    const identity = { workspaceId, conversationId };
    return cache.lookup(identity) ?? cache.create(identity);
  }, [cache, workspaceId, conversationId]);
  useLayoutEffect(() => { if (slot) cache.visit(slot); }, [cache, slot]);
  const generation = useSyncExternalStore(slot?.subscribe ?? emptySubscribe, slot?.generation ?? emptyGeneration);
  return { slot, generation };
}

export function useBotSwitchSlot(workspaceId: string | undefined) {
  const slot = useContext(BotSwitchScope);
  return slot?.workspaceId === workspaceId ? slot : null;
}

export function useBotSwitchValue<K extends keyof BotSwitchSections>(slot: BotSwitchSlot | null, section: K) {
  return useSyncExternalStore(slot?.subscribe ?? emptySubscribe, () => slot?.read(section)?.value);
}

export function useBotSwitchFailed(slot: BotSwitchSlot | null, section: keyof BotSwitchSections) {
  return useSyncExternalStore(slot?.subscribe ?? emptySubscribe, () => slot?.read(section)?.phase === 'errored');
}
