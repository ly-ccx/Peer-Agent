import type { QuietInspectTarget } from '@peer-agent/protocol';
export interface QuietInspect {
  readonly itemId?: string;
  readonly target: QuietInspectTarget;
  readonly triggerRowId?: string;
}
export interface QuietState {
  expandedDigests: ReadonlyMap<string, boolean>;
  expandedSilentTurns: ReadonlySet<string>;
  activeQuietInspect: QuietInspect | null;
}
export const initialQuietState: QuietState = {
  expandedDigests: new Map(),
  expandedSilentTurns: new Set(),
  activeQuietInspect: null,
};
export type QuietAction =
  { type: 'digest' | 'turn'; id: string } | { type: 'inspect'; value: QuietInspect | null };
// Only explicit choices are stored. Every unpinned run (including a former tail) defaults closed.
export function quietReducer(state: QuietState, action: QuietAction): QuietState {
  if (action.type === 'inspect') return { ...state, activeQuietInspect: action.value };
  if (action.type === 'digest')
    return {
      ...state,
      expandedDigests: new Map(state.expandedDigests).set(action.id, !state.expandedDigests.get(action.id)),
    };
  const expandedSilentTurns = new Set(state.expandedSilentTurns);
  if (!expandedSilentTurns.delete(action.id)) expandedSilentTurns.add(action.id);
  return { ...state, expandedSilentTurns };
}
