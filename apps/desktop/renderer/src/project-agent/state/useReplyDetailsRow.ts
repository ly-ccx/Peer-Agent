import { useEffect, useState } from 'react';
import { clientApi } from '../../clientApi';
import { isActivityRunning, replyDetailsFromPage } from './botActivityState';
import { type ConversationDisplayRow } from './botConversationState';

/** Full process data belongs to the selected detail, never the refreshing chat page. */
export function useReplyDetailsRow(workspaceId: string, id: string | null, fallback: ConversationDisplayRow | undefined, conversationId?: string) {
  const live = fallback?.type === 'activity' || fallback?.type === 'message' && isActivityRunning(fallback.activity ?? null);
  const key = JSON.stringify([workspaceId, conversationId, id]);
  const [snapshot, setSnapshot] = useState<{ key: string; row?: ConversationDisplayRow; loading: boolean } | null>(null);
  useEffect(() => {
    if (!id || live) return;
    let current = true;
    let request = 0;
    setSnapshot(previous => previous?.key === key ? previous : { key, loading: true });
    const read = async () => {
      const sequence = ++request;
      try {
        const result = await clientApi.projectAgentReadConversation({ workspaceId, conversationId, processFor: id });
        if (!current || sequence !== request) return;
        setSnapshot(previous => ({
          key, loading: false, row: replyDetailsFromPage(id, result) ?? (previous?.key === key ? previous.row : undefined),
        }));
      } catch {
        if (current && sequence === request) {
          setSnapshot(previous => previous?.key === key ? { ...previous, loading: false } : { key, loading: false });
        }
      }
    };
    const unsubscribe = clientApi.onProjectAgentConversationChanged(event => {
      if (event.workspaceIds.includes(workspaceId)) void read();
    });
    void read();
    return () => { current = false; unsubscribe(); };
  }, [workspaceId, conversationId, id, live, key]);
  return !id || live ? { row: fallback, loading: false }
    : snapshot?.key === key ? { ...snapshot, row: snapshot.row ?? fallback } : { row: fallback, loading: !fallback };
}
