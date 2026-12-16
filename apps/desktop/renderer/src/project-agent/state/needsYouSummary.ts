import type { NeedsYouActionProjection as Action } from '@peer-agent/protocol';

/** Only actions granted for this snapshot can reach a control. */
export function availableActions(actions: readonly Action[], blocked: boolean) {
  return actions.filter(a => a.enabled && (!blocked || a.kind === 'reconcile'))
    .sort((a,b) => a.priority - b.priority);
}
