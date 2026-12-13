import { useState } from 'react';
import type { BotChatCard } from '../state/botConversationState';

function visibleOnRead(card: BotChatCard) {
  if (card.handoff?.status === 'closed_external' || card.handoff?.status === 'discarded') return false;
  return card.kind !== 'question' || card.resolvedState !== 'resolved'
    || card.handoff?.status === 'published_branch';
}

/** A host may remove an answered card before the presentation finishes closing it. */
export function useCardPresence(cards: readonly BotChatCard[]) {
  const [state, setState] = useState({ source: cards, visible: cards.filter(visibleOnRead) });
  let visible = state.visible;
  if (state.source !== cards) {
    visible = cards.filter(card => visibleOnRead(card)
      || !card.handoff && state.visible.some(previous => previous.cardId === card.cardId));
    visible = [...visible, ...state.visible.filter(card => !card.handoff && card.kind === 'question' && card.resolvedState !== 'resolved'
      && !cards.some(next => next.cardId === card.cardId)).map(card => ({ ...card, resolvedState: 'resolved' as const }))];
    setState({ source: cards, visible });
  }
  return { visible, close: (cardId: string) => setState(current => ({ ...current,
    visible: current.visible.filter(card => card.cardId !== cardId) })) };
}
