import { BrowserEvidenceLink } from './BrowserEvidenceLink';
import type { I18nRuntime } from '@peer-agent/i18n';
import { useEffect, useState } from 'react';
import { clientApi } from '../../clientApi';
import { readBotCards, type BotChatCard } from '../state/botConversationState';
import { CardView } from './CardView';

export function useDirectToolApprovalCards(workspaceId: string, conversationId: string | null) {
  const [cards, setCards] = useState<readonly BotChatCard[]>([]);
  useEffect(() => {
    if (!conversationId) return;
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
      if (!event.workspaceIds.length || event.workspaceIds.includes(workspaceId)) void read();
    };
    const off = clientApi.onProjectAgentChanged(change);
    const offConversation = clientApi.onProjectAgentConversationChanged(change);
    void read();
    return () => { closed = true; off(); offConversation(); };
  }, [workspaceId, conversationId]);
  return cards.filter(card => card.refs?.conversationId === conversationId);
}

export function DirectToolApprovalCards({ workspaceId, workspacePath, conversationId, i18n, cards }: {
  readonly workspaceId: string;
  readonly workspacePath?: string;
  readonly conversationId: string;
  readonly i18n: I18nRuntime;
  readonly cards?: readonly BotChatCard[];
}) {
  const standalone = useDirectToolApprovalCards(workspaceId, cards ? null : conversationId);
  const visible = cards ?? standalone;
  const scope = JSON.stringify([workspaceId, conversationId]);
  const [history, setHistory] = useState<{ scope: string; observations: { turn: string; call: string }[] }>({ scope, observations: [] });
  useEffect(() => {
    const completed = visible.flatMap(card => card.refs?.capabilityId === 'local.browser.observe'
      && card.resolution?.state === 'approved' && card.refs.turnId && card.refs.toolCallId
      ? [{ turn: card.refs.turnId, call: card.refs.toolCallId }] : []);
    setHistory(previous => {
      const retained = previous.scope === scope ? previous.observations : [];
      const fresh = completed.filter(row => !retained.some(old => row.call === old.call && row.turn === old.turn));
      return !fresh.length && previous.scope === scope ? previous : { scope, observations: [...retained, ...fresh].slice(-8) };
    });
  }, [scope, visible]);
  return <>
    {history.scope === scope && history.observations.map(row => <BrowserEvidenceLink key={row.call} workspaceId={workspaceId}
      turnId={row.turn} toolCallId={row.call} isZh={i18n.locale.startsWith('zh')} />)}
    <CardView workspaceId={workspaceId} workspacePath={workspacePath} cards={visible} i18n={i18n} />
  </>;

}
