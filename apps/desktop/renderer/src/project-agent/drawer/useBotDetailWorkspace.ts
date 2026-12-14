import { useEffect, useLayoutEffect, useRef } from 'react';
import { useResourceWorkspace } from '../../workbench/ResourceWorkspaceContext';
import { botDetailReference } from './botDetailReference';
import { resourceDetailKey } from '../../workbench/resourceDetailState';
import type { DrawerMemory } from '../state/drawerState';
import type { BotInspect } from './agentProcess';

/** Only reply inspection belongs in the resource pane. Bot management owns its own drawer. */
export function useBotDetailWorkspace(
  workspaceId: string, memory: DrawerMemory, inspect: BotInspect | null, title: string,
  restoreInspect: (inspect: BotInspect) => void,
  badge?: string,
) {
  const workspace = useResourceWorkspace();
  const show = workspace?.showDetails, clear = workspace?.clearDetail, updateTitle = workspace?.updateDetailTitle;
  const restored = useRef<BotInspect | null>(null);
  const reference = botDetailReference(workspaceId, inspect);
  const key = resourceDetailKey(reference);
  const ready = !!workspace?.ready && workspace.owner?.workspaceId === workspaceId;
  useLayoutEffect(() => { if (ready && !inspect) clear?.(); }, [ready, clear, !!inspect]);
  useEffect(() => {
    if (!ready || !inspect || !memory.open) return;
    if (restored.current === inspect) {
      restored.current = null;
      return;
    }
    // A fresh chat entry establishes a root even if the pane already shows the same reply.
    show?.({
      target: reference, title, ...(badge !== undefined ? { badge } : {}),
      restore: () => { restored.current = inspect; restoreInspect(inspect); },
    }, inspect.fromReplyId ? { workspaceId, kind: 'reply', replyId: inspect.fromReplyId } : undefined);
  }, [ready, show, memory.open, key, inspect, restoreInspect]);
  useEffect(() => {
    if (ready && inspect) updateTitle?.(reference, title, badge);
  }, [ready, updateTitle, key, title, badge, !!inspect]);
  return inspect ? workspace : null;
}
