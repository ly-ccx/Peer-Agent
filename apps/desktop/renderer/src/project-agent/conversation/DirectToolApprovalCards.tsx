import type { I18nRuntime } from '@peer-agent/i18n';
import { useEffect, useState } from 'react';
import { clientApi } from '../../clientApi';
import { readBotCards, type BotChatCard } from '../state/botConversationState';
import { CardView } from './CardView';

export function DirectToolApprovalCards({ workspaceId, conversationId, i18n }: {
  readonly workspaceId: string;
  readonly conversationId: string;
  readonly i18n: I18nRuntime;
}) {
  const [cards, setCards] = useState<readonly BotChatCard[]>([]);
  useEffect(() => {
    let generation = 0;
    let closed = false;
    const read = async () => {
      const source = ++generation;
      try {
        const result = await clientApi.projectAgentListApprovals({ workspaceId, conversationId, directTurn: true });
        if (closed || source !== generation) return;
        setCards(result.ok ? readBotCards(result.directCards)
          .filter(card => card.refs?.conversationId === conversationId && card.refs.toolCallId) : []);
      } catch {
        if (!closed && source === generation) setCards([]);
      }
    };
    const change = (event: { workspaceIds: readonly string[] }) => {
      if (event.workspaceIds.includes(workspaceId)) void read();
    };
    const off = clientApi.onProjectAgentChanged(change);
    const offConversation = clientApi.onProjectAgentConversationChanged(change);
    void read();
    return () => { closed = true; off(); offConversation(); };
  }, [workspaceId, conversationId]);
  return <CardView workspaceId={workspaceId} cards={cards.filter(card => card.refs?.conversationId === conversationId)} i18n={i18n} />;
}
