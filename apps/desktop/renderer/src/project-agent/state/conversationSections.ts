import { normalizeBotMessage, type BotChatMessage } from './botConversationState.ts';

const isReplyAttemptCard = (card: Readonly<Record<string, unknown>>) => card.kind === 'agent_unavailable' || card.kind === 'agent_stopped';

function retiredHandoff(card: { handoff?: unknown }) {
  const status = (card.handoff as { status?: string } | undefined)?.status;
  return status === 'closed_external' || status === 'discarded';
}

/** A card snapshot enriches public messages without owning or replacing their history. */
export function mergeConversationCards(messages: readonly BotChatMessage[], cards: readonly Record<string, unknown>[]): BotChatMessage[] {
  const byId = new Map(cards.filter(card => typeof card.cardId === 'string').map(card => [card.cardId, card]));
  const attached = new Set<string>();
  // Handoff questions are ephemeral plan projections. Retire an old version
  // only when the host has supplied its replacement for this exact task.
  const handoffs = new Map(cards.flatMap(card => {
    const session = (card.refs as { sessionId?: string } | undefined)?.sessionId;
    return card.handoff && session ? [[session, card] as const] : [];
  }));
  const result = messages.flatMap(message => {
    const linked = cards.filter(card => {
      const refs = card.refs as { replyMessageId?: string; turnId?: string } | undefined;
      return refs?.replyMessageId === message.id || isReplyAttemptCard(card) && message.kind === 'system_card'
        && Boolean(message.turnId) && refs?.turnId === message.turnId
        && (!message.cards.length || message.cards.some(existing => existing.kind === card.kind));
    });
    const existing = message.cards.map(card => {
      const current = card.handoff && card.refs?.sessionId ? handoffs.get(card.refs.sessionId) : undefined;
      const next = current ?? byId.get(card.cardId) ?? card;
      return [String(next.cardId), next] as const;
    });
    const combined = [...new Map([...existing,
      ...linked.map(card => [String(card.cardId), card] as const)]).values()].filter(card => !retiredHandoff(card));
    if (!combined.length && message.kind === 'system_card' && !message.content && message.cards.some(card => card.handoff)) return [];
    for (const card of combined) attached.add(String(card.cardId));
    if (JSON.stringify(combined) === JSON.stringify(message.cards)) return message;
    return normalizeBotMessage({ ...message, cards: combined }) || message;
  });
  for (const card of cards) {
    // Recovery belongs to its persisted attempt in the paged timeline. An open
    // historical failure is not a new failure of the latest successful reply.
    if (isReplyAttemptCard(card)) continue;
    const status = (card.handoff as { status?: string } | undefined)?.status;
    if (retiredHandoff(card)) continue;
    if (attached.has(String(card.cardId)) || (card.resolvedState === 'resolved' && status !== 'published_branch') || (card.refs as { replyMessageId?: string } | undefined)?.replyMessageId) continue;
    const message = normalizeBotMessage({ id: card.cardId, kind: 'system_card', role: 'assistant', content: '', cards: [card] });
    if (message) result.push(message);
  }
  return result;
}

export function statusAfterRefreshFailure(current: 'loading' | 'ready' | 'error') {
  return current === 'ready' ? 'ready' : 'error';
}
