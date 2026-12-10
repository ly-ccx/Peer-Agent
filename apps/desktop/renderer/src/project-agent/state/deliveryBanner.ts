/** An in-thread failure card already explains a turn the engine reached or failed to prepare. */
export function suppressExecutionFailureBanner(
  blocker: { readonly stage?: string; readonly errorCode?: string } | null | undefined,
  messages: readonly { readonly cards?: readonly { readonly kind: string; readonly resolvedState?: string }[] }[],
): boolean {
  if (!blocker) return false;
  const executionDuplicate = blocker.stage === 'execution' && blocker.errorCode === 'INPUT_EXECUTION_FAILED';
  const modelDuplicate = blocker.stage === 'model';
  if (!executionDuplicate && !modelDuplicate) return false;
  return messages.some(message => Boolean(message.cards?.some(card =>
    (card.kind === 'agent_unavailable' || card.kind === 'agent_stopped') && card.resolvedState !== 'resolved')));
}
