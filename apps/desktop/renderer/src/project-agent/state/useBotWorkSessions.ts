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
}

/** Selected bot's existing host facts, shared by conversation and profile. */
export function useBotWorkSessions(slot: BotSwitchSlot | null, generation: number, active = true) {
  const activeRef = useRef(active);
  activeRef.current = active;
  const refreshRef = useRef<ReturnType<typeof createConversationRefresh> | null>(null);
  const shared = useBotSwitchValue(slot, 'sessions');
  const failed = useBotSwitchFailed(slot, 'sessions');
  const [live, setLive] = useState<LiveSessions>();
  const reload = useCallback(() => refreshRef.current?.request() ?? Promise.resolve(), []);
  useEffect(() => {
    if (!slot) return;
    const { workspaceId } = slot;
    let cancelled = false;
    const publishFailure = (code?: string) => {
      if (cancelled || slot.generation() !== generation) return;
      setLive(previous => {
        if (!isBotDisplayInvalidation(code) && previous?.slot === slot && previous.generation === generation) {
          return previous.available ? { ...previous, available: false } : previous;
        }
        return { slot, generation, available: false };
      });
    };
    const refresh = createConversationRefresh(async () => {
      const ticket = slot.begin('sessions');
      try {
        const result = await clientApi.projectAgentListSessions({ workspaceId, includeMatterOwners: true });
        if (result?.ok) {
          const sessions = (result.sessions ?? []).map(readDrawerSession).filter((session): session is DrawerSession => session !== null);
          const next = reconcileFacts(slot.read('sessions')?.value ?? noSessions, sessions, row => row.sessionId);
          ticket.commit(next);
          if (cancelled || slot.generation() !== generation) return;
          // The mounted view still receives live facts after the slot is evicted
          // or declines an oversized snapshot.
          setLive(slot.read('sessions')?.value === next ? undefined : { slot, generation, value: next, available: true });
        } else {
          ticket.fail(result?.code);
          publishFailure(result?.code);
        }
      } catch { ticket.fail(); publishFailure(); }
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
  const known = shared ?? current?.value;
  const sessions = known ?? noSessions;
  const available = known !== undefined && (current?.available ?? !failed);
  const index = useMemo(() => indexBotWork(sessions, available), [sessions, available]);
  return { sessions, available, index, reload };
}
