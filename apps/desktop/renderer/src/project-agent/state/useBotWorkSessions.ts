import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { createConversationRefresh } from './conversationRefresh';
import { indexBotWork } from './botWorkState';
import { reconcileFacts } from './reconcileFacts';
import { readDrawerSession, type DrawerSession } from './drawerState';
import { isBotDisplayInvalidation, type BotSwitchSlot } from './botSwitchViewCache';
import { useBotSwitchFailed, useBotSwitchValue } from './useBotSwitchView';

const noSessions: readonly DrawerSession[] = [];

/** Selected bot's existing host facts, shared by conversation and profile. */
export function useBotWorkSessions(slot: BotSwitchSlot | null, generation: number, active = true) {
  const activeRef = useRef(active);
  activeRef.current = active;
  const refreshRef = useRef<ReturnType<typeof createConversationRefresh> | null>(null);
  const shared = useBotSwitchValue(slot, 'sessions');
  const failed = useBotSwitchFailed(slot, 'sessions');
  const [live, setLive] = useState<{ slot: BotSwitchSlot; generation: number; value: readonly DrawerSession[] }>();
  const reload = useCallback(() => refreshRef.current?.request() ?? Promise.resolve(), []);
  useEffect(() => {
    if (!slot) return;
    const { workspaceId } = slot;
    let cancelled = false;
    const refresh = createConversationRefresh(async () => {
      const ticket = slot.begin('sessions');
      try {
        const result = await clientApi.projectAgentListSessions({ workspaceId, includeMatterOwners: true });
        if (result?.ok) {
          const sessions = (result.sessions ?? []).map(readDrawerSession).filter((session): session is DrawerSession => session !== null);
          const next = reconcileFacts(slot.read('sessions')?.value ?? noSessions, sessions, row => row.sessionId);
          ticket.commit(next);
          if (!cancelled && !slot.read('sessions')?.value && slot.generation() === generation) setLive({ slot, generation, value: next });
        } else {
          ticket.fail(result?.code);
          if (isBotDisplayInvalidation(result?.code) && !cancelled) setLive(undefined);
        }
      } catch { ticket.fail(); }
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
  const known = shared ?? (live?.slot === slot && live?.generation === generation ? live.value : undefined);
  const sessions = known ?? noSessions;
  const available = known !== undefined && !failed;
  const index = useMemo(() => indexBotWork(sessions, available), [sessions, available]);
  return { sessions, available, index, reload };
}
