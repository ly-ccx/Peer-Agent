import type { CoordinationDecisionCard, CoordinationDecisionCardOption } from '@peer-agent/protocol';

export type ParentCoordinationWait = 'waiting_parent_agent' | 'parent_decision_pending_delivery';

export function readParentCoordinationWait(value: unknown): ParentCoordinationWait | undefined {
  if (value === 'waiting_parent_agent' || value === 'parent_decision_pending_delivery') return value;
}

function objectRecord(value: unknown): Record<string, unknown> | undefined {
  if (value !== null && typeof value === 'object' && !Array.isArray(value)) return value as Record<string, unknown>;
}

function readOption(value: unknown): CoordinationDecisionCardOption | undefined {
  const option = objectRecord(value);
  if (!option || typeof option.label !== 'string') return;
  const { actionKind, label } = option;
  if (actionKind === 'cancel' || actionKind === 'free_text') return { actionKind, label };
  if (actionKind === 'answer' && typeof option.id === 'string' && typeof option.summary === 'string') {
    return { actionKind, label, id: option.id, summary: option.summary, recommended: option.recommended === true };
  }
}

export function readCoordinationDecision(value: unknown): CoordinationDecisionCard | undefined {
  const card = objectRecord(value);
  if (!card || card.kind !== 'needs-you' || typeof card.requestId !== 'string' || !card.requestId
    || typeof card.revision !== 'number' || !Number.isSafeInteger(card.revision) || card.revision < 1
    || typeof card.question !== 'string' || typeof card.parentRationale !== 'string'
    || card.freeText !== true || !Array.isArray(card.options) || card.options.length < 2 || card.options.length > 3) return;
  const options = card.options.map(readOption);
  if (!options.every(option => option !== undefined)) return;
  const recentQuestions = Array.isArray(card.recentQuestions)
    ? card.recentQuestions.slice(-2).flatMap(value => {
      const recent = objectRecord(value);
      return recent && typeof recent.question === 'string' && typeof recent.answer === 'string'
        ? [{ question: recent.question, answer: recent.answer }] : [];
    }) : undefined;
  return {
    kind: card.kind, requestId: card.requestId, revision: card.revision, question: card.question,
    parentRationale: card.parentRationale, freeText: true, options, recentQuestions,
    ...(typeof card.context === 'string' ? { context: card.context } : {}),
  };
}
