import { useEffect, useState } from 'react';
import type { ProjectAgentActivity } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { isActivityRunning, mergeBotActivity } from '../state/botActivityState';

/** Keep token updates local. Only a change of active thread affects the waiting Worker's label. */
export function useParentActivity(workspaceId: string, conversationId?: string | null): boolean {
  const [activeThread, setActiveThread] = useState<string | null>(null);
  useEffect(() => {
    setActiveThread(null);
    if (!conversationId) return;
    let current: ProjectAgentActivity | null = null;
    let disposed = false;
    const receive = (event?: ProjectAgentActivity | null) => {
      if (disposed || event?.workspaceId !== workspaceId || event.conversationId !== conversationId) return;
      current = mergeBotActivity(current, event, workspaceId);
      setActiveThread(isActivityRunning(current) ? conversationId : null);
    };
    const unsubscribe = clientApi.onProjectAgentActivity(receive);
    void clientApi.projectAgentReadConversation({
      workspaceId, conversationId, presentationOnly: true, view: 'interactions', limit: 1,
    }).then(result => { if (result.ok) receive(result.activity); }).catch(() => {});
    return () => { disposed = true; unsubscribe(); };
  }, [workspaceId, conversationId]);
  return Boolean(conversationId && activeThread === conversationId);
}
