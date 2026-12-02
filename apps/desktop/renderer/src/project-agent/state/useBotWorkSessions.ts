import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { createConversationRefresh } from './conversationRefresh';
import { indexBotWork } from './botWorkState';
import { reconcileFacts } from './reconcileFacts';
import { readDrawerSession, type DrawerSession } from './drawerState';
import { isBotDisplayInvalidation, type BotSwitchSlot } from './botSwitchViewCache';
import { useBotSwitchFailed, useBotSwitchValue } from './useBotSwitchView';

const noSessions: readonly DrawerSession[] = [];

interface LiveSessions {
  readonly slot: BotSwitchSlot;
  readonly generation: number;
  readonly value?: readonly DrawerSession[];
  readonly available: boolean;
  readonly hasMore: boolean;
}

/** Keep the first page warm across Bot switches. Expanded history belongs to the current visit. */
export function useBotWorkSessions(slot: BotSwitchSlot | null, generation: number, active = true) {
  const activeRef = useRef(active);
  activeRef.current = active;
  const refreshRef = useRef<ReturnType<typeof createConversationRefresh> | null>(null);
  const shared = useBotSwitchValue(slot, 'sessions');
  const failed = useBotSwitchFailed(slot, 'sessions');
  const [live, setLive] = useState<LiveSessions>();
  const [loadingMore, setLoadingMore] = useState(false);
  const pages = useRef(1);
  const reload = useCallback(() => refreshRef.current?.request() ?? Promise.resolve(), []);
  const loadMore = useCallback(() => {
    pages.current++;
    setLoadingMore(true);
    return reload();
  }, [reload]);
  useEffect(() => {
    pages.current = 1;
    setLoadingMore(false);
    if (!slot) return;
    const { workspaceId } = slot;
    let cancelled = false;
    const publishFailure = (code?: string) => {
      if (cancelled || slot.generation() !== generation) return;
      setLive(previous => {
        if (!isBotDisplayInvalidation(code) && previous?.slot === slot && previous.generation === generation) {
          return previous.available ? { ...previous, available: false } : previous;
        }
        return { slot, generation, available: false, hasMore: false };
      });
    };
    const refresh = createConversationRefresh(async () => {
      const ticket = slot.begin('sessions');
      const requestedPages = pages.current;
      try {
        const all = new Map<string, DrawerSession>();
        let first: readonly DrawerSession[] = noSessions;
        let cursor: string | undefined;
        for (let page = 0; page < requestedPages && !cancelled && slot.generation() === generation; page++) {
          const result = await clientApi.projectAgentListSessions({ workspaceId, includeMatterOwners: true, ...(cursor ? { cursor } : {}) });
          if (!result?.ok) {
            ticket.fail(result?.code);
            publishFailure(result?.code);
            return;
          }
          for (const row of result.sessions ?? []) {
            const session = readDrawerSession(row);
            if (session && !all.has(session.sessionId)) all.set(session.sessionId, session);
          }
          if (page === 0) first = reconcileFacts(slot.read('sessions')?.value ?? noSessions, [...all.values()], row => row.sessionId);
          const next = result.nextCursor || undefined;
          if (!next || next === cursor) { cursor = undefined; break; }
          cursor = next;
        }
        if (cancelled || slot.generation() !== generation) return;
        ticket.commit(first);
        // The mounted view still receives authorized facts after eviction or an oversized snapshot.
        const value = requestedPages > 1 ? [...all.values()] : slot.read('sessions')?.value === first ? undefined : first;
        setLive({ slot, generation, value, available: true, hasMore: Boolean(cursor) });
      } catch {
        ticket.fail();
        publishFailure();
      } finally {
        if (!cancelled && requestedPages === pages.current) setLoadingMore(false);
      }
    }, { active: activeRef.current });
    refreshRef.current = refresh;
    const changed = (event: { workspaceIds?: readonly string[] }) => {
      if (!event.workspaceIds?.length || event.workspaceIds.includes(workspaceId)) void refresh.request();
    };
    const offFacts = clientApi.onProjectAgentChanged(changed);
    const offMessages = clientApi.onProjectAgentConversationChanged(changed);
    const offMatter = clientApi.onProjectMatterChanged?.(event => {
      if (event.workspaceId === workspaceId) void refresh.request();
    });
    void refresh.start();
    return () => { offMatter?.(); cancelled = true; refreshRef.current = null; refresh.stop(); offFacts?.(); offMessages?.(); };
  }, [slot, generation]);
  useEffect(() => { refreshRef.current?.setActive(active); }, [active]);
  const current = live?.slot === slot && live.generation === generation ? live : undefined;
  const known = current?.value ?? shared;
  const sessions = known ?? noSessions;
  const available = known !== undefined && (current?.available ?? !failed);
  const work = useMemo(() => indexBotWork(sessions, available), [sessions, available]);
  const hasMore = available && current?.hasMore;
  const index = useMemo<ReturnType<typeof indexBotWork>>(() => hasMore
    ? { ...work, more: { loading: loadingMore, load: loadMore } } : work, [work, hasMore, loadingMore, loadMore]);
  return { sessions, available, index, reload };
}
