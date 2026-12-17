import { availableActions } from './needsYouSummary';
import { createContext, useContext, useEffect, useMemo, useSyncExternalStore } from 'react';
import type { NeedsYouActionProjection as Action, ProjectionScope, ReadProjectionV1Response as Snapshot } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { acceptSnapshot, readSnapshot } from './projectionSnapshot';
import { publishProjectionAttention } from './projectionAttentionStore';

type State = { snapshot?: Snapshot; busy?: string; notice?: 'pending' | 'conflict' | 'error' | 'offline' };
function controller(scope: ProjectionScope, locale: 'zh' | 'en') {
  let state: State = {};
  let generation = 0;
  let mounted = false;
  let running = false;
  let dirty = false;
  const listeners = new Set<() => void>();
  const update = (patch: Partial<State>) => {
    state = {...state, ...patch};
    listeners.forEach(fn => fn());
  };
  const refresh = async () => {
    if (!mounted) return;
    if (running) { dirty = true; return; }
    const id = generation;
    running = true;
    do {
      dirty = false;
      try {
        const page = await readSnapshot(scope, locale, clientApi.projectAgentReadProjectionV1, () => id === generation);
        if (id !== generation) return;
        if (page) {
          const accepted = acceptSnapshot(state.snapshot, page);
          update({snapshot: accepted, ...((state.notice === 'error' || state.notice === 'offline') && {notice: undefined})});
          publishProjectionAttention(scope.workspaceId, accepted);
        }
      } catch (error) {
        if (id !== generation) return;
        if (error instanceof Error && error.message === 'PermissionDenied') {
          update({snapshot: undefined});
          publishProjectionAttention(scope.workspaceId, undefined);
        }
        update({notice: error instanceof Error && error.message === 'offline_cutover_required' ? 'offline' : 'error'});
      }
    } while (dirty);
    running = false;
  };
  function start() {
    mounted = true;
    const invalidated = ({workspaceIds}: {workspaceIds: readonly string[]}) => {
      if (workspaceIds.includes(scope.workspaceId)) void refresh();
    };
    const off = [clientApi.onProjectAgentChanged(invalidated), clientApi.onProjectAgentConversationChanged(invalidated),
      clientApi.onProjectMatterChanged?.(e => { if (e.workspaceId === scope.workspaceId) void refresh(); }),
      clientApi.botBus?.onChange(() => void refresh())];
    void refresh();
    return () => { mounted = false; generation++; running = false; off.forEach(fn => fn?.()); };
  }
  let operation: {key: string; id: string} | undefined;
  async function act(action: Action, answers?: unknown) {
    if (!mounted || state.busy || !action.enabled || !state.snapshot?.actions.includes(action)
      || (quarantine(state.snapshot) && action.kind !== 'reconcile')) return 'blocked';
    const call = action.kind === 'retry_attempt' ? clientApi.projectAgentRetryAttempt
      : action.kind === 'retry_finalization' ? clientApi.projectAgentReopenFinalization
      : action.kind === 'decision_gate' ? clientApi.projectAgentAnswerDecisionGate
      : action.kind === 'reconcile' ? clientApi.projectAgentReconcileEffectUnknown : undefined;
    if (!call) return 'blocked';
    const key = JSON.stringify([action.actionId, action.version, answers]);
    if (key !== operation?.key) operation = {key, id: crypto.randomUUID()};
    update({busy: action.actionId, notice: undefined});
    try {
      const response = await call({...scope, actionId: action.actionId, expectedVersion: action.version,
        operationId: operation.id, ...(answers !== undefined && {answers})});
      if ('code' in response) {
        if (response.code !== 'UNAVAILABLE') operation = undefined;
        update({notice: response.code === 'VERSION_CONFLICT' ? 'conflict' : 'error'});
        return response.code;
      }
      if (response.status !== 'committed' && response.status !== 'pending_reconciliation') throw Error('invalid_action_response');
      operation = undefined;
      if (response.status === 'pending_reconciliation') update({notice: 'pending'});
      return response.status;
    } catch { update({notice: 'error'}); return 'error'; }
    finally { await refresh(); update({busy: undefined}); }
  }
  return {read: () => state, subscribe(fn: () => void) { listeners.add(fn); return () => { listeners.delete(fn); }; },
    start, refresh, act, scope, locale};
}
function quarantine(snapshot?: Snapshot) {
  return snapshot?.actions.find(a => a.kind === 'quarantine' || 'gateId' in a.subject && a.subject.gateId === 'workspace-quarantine');
}
const empty = () => undefined;
export function useBotProjection(workspaceId: string, botId: string | undefined, logicalConversationId: string | undefined,
  active: boolean, locale: 'zh' | 'en') {
  const store = useMemo(() => botId && logicalConversationId
    ? controller({workspaceId, botId, logicalConversationId}, locale) : undefined, [workspaceId, botId, logicalConversationId, locale]);
  useEffect(() => active ? store?.start() : undefined, [store, active]);
  const state = useSyncExternalStore(store?.subscribe ?? (() => empty), store?.read ?? empty);
  if (!store) return;
  const blocked = quarantine(state?.snapshot);
  const actions = active ? availableActions(state?.snapshot?.actions ?? [], Boolean(blocked)) : [];
  return {...store, ...state, active, blocked, actions};
}
export type Projection = NonNullable<ReturnType<typeof useBotProjection>>;
export const ProjectionContext = createContext<Projection | undefined>(undefined);
export const useProjection = () => useContext(ProjectionContext);
