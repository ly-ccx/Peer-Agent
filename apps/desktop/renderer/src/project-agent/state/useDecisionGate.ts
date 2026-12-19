import { useProjection, type Projection } from './useBotProjection';
import { useEffect, useMemo, useSyncExternalStore } from 'react';
import type { DecisionGate, DecisionGateRef, GateAnswer, Matter } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';

type Snapshot = {
  gate?: DecisionGate;
  target?: Pick<Matter, 'matterId' | 'number' | 'title'>;
  draft: ReadonlyMap<string, GateAnswer>;
  busy: boolean;
  conflict: boolean;
  error?: 'loadFailed' | 'failed';
};
const controllers = new Map<string, ReturnType<typeof createController>>();
const identity = ({ workspaceId, matterId, gateId }: DecisionGateRef) => JSON.stringify([workspaceId, matterId, gateId]);

export function validGateAnswer(answer?: GateAnswer) {
  return Boolean(answer?.optionId || (answer?.text?.trim() && new TextEncoder().encode(answer.text).length <= 2048));
}

// Both surfaces subscribe to this snapshot. Mutate the lock before awaiting IPC,
// including when a second click arrives before React paints the disabled state.
function createController(ref: DecisionGateRef, initial?: DecisionGate) {
  const { workspaceId, matterId, gateId } = ref;
  const key = identity(ref);
  const listeners = new Set<() => void>();
  let snapshot: Snapshot = { gate: initial, draft: new Map(), busy: false, conflict: false };
  let operation: { signature: string; id: string } | undefined;
  let ticket = 0;
  let unsubscribe: (() => void) | undefined;
  function update(patch: Partial<Snapshot>) {
    snapshot = { ...snapshot, ...patch };
    for (const listener of listeners) listener();
  }
  function adopt(gate: DecisionGate, explicit = false) {
    const previous = snapshot.gate;
    if (identity(gate) !== key || (previous && previous.version > gate.version)) return;
    const changed = previous && previous.version !== gate.version;
    if (changed && gate.status === 'open' && snapshot.draft.size && !explicit) {
      update({ conflict: true });
      return;
    }
    if (gate.status !== 'open') update({ gate, conflict: false, error: undefined, draft: new Map() });
    else if (!previous || changed || explicit) update({ gate, conflict: false, error: undefined });
  }
  async function refresh(explicit = true) {
    const request = ++ticket;
    try {
      const result = await clientApi.projectMatter({ method: 'get', workspaceId, matterId, page: { activityLimit: 1, runLimit: 1 } });
      if (request !== ticket) return;
      if (!result.ok || result.matter.matterId !== matterId) { update({ error: 'loadFailed' }); return; }
      const { openGate, lastGate, title, number, status } = result.matter;
      update({ target: { matterId, title, number }, error: undefined });
      const gate = [openGate, lastGate].find(g => g && identity(g) === key);
      if (gate) adopt(gate, explicit);
      else if (openGate || lastGate || status === 'cancelled') {
        // Old references must never inherit the replacement's submit target.
        adopt({ workspaceId, matterId, gateId, status: status === 'cancelled' ? 'cancelled' : 'superseded',
          version: snapshot.gate?.version ?? 1, expectedMatterVersion: result.matter.revision,
          contextMd: '', questions: [], createdAt: '', updatedAt: '' });
      } else update({ error: 'loadFailed' });
    } catch {
      if (request === ticket) update({ error: 'loadFailed' });
    }
  }
  function dispose() {
    if (listeners.size || snapshot.busy) return;
    unsubscribe?.();
    unsubscribe = undefined;
    ticket++;
    controllers.delete(key);
  }
  function subscribe(listener: () => void) {
    listeners.add(listener);
    if (listeners.size === 1) {
      unsubscribe = clientApi.onProjectMatterChanged?.(event => {
        if (event.workspaceId === workspaceId && event.matterId === matterId) void refresh(false);
      });
    }
    return () => { listeners.delete(listener); queueMicrotask(dispose); };
  }
  async function submit(projection?: Projection) {
    const { gate, draft, busy, conflict } = snapshot;
    if (!gate || gate.status !== 'open' || busy || conflict || snapshot.error === 'loadFailed') return;
    const answers = gate.questions.map(q => draft.get(q.questionId));
    if (!answers.every((a): a is GateAnswer => validGateAnswer(a))) return;
    const payload = { workspaceId, matterId, gateId, expectedVersion: gate.version, expectedMatterVersion: gate.expectedMatterVersion, answers };
    const signature = JSON.stringify(payload);
    if (operation?.signature !== signature) operation = { signature, id: crypto.randomUUID() };
    update({ busy: true, error: undefined });
    try {
      if (projection) {
        const action = projection.actions.find(a => a.kind === 'decision_gate' && 'gateId' in a.subject && a.subject.gateId === gateId);
        if (!action || action.version !== gate.version) { update({ conflict: true }); return; }
        const result = await projection.act(action, answers);
        if (result === 'committed') await refresh(false);
        else if (result === 'VERSION_CONFLICT') update({ conflict: true });
        else update({ error: 'failed' });
        return;
      }
      const result = await clientApi.projectMatter({ method: 'answer_gate', version: 1, ...payload, operationId: operation.id });
      if (result.ok) adopt(result.gate);
      else if (result.code === 'VERSION_CONFLICT') update({ conflict: true });
      else update({ error: 'failed' });
    } catch { update({ error: 'failed' }); }
    finally { update({ busy: false }); dispose(); }
  }
  function edit(questionId: string, answer?: GateAnswer) {
    if (snapshot.busy || snapshot.gate?.status !== 'open') return;
    const draft = new Map(snapshot.draft);
    if (answer) draft.set(questionId, answer);
    else draft.delete(questionId);
    update({ draft });
  }
  return { subscribe, read: () => snapshot, adopt, refresh, submit,
    onAnswer(questionId: string, optionId: string, projection?: Projection) {
      if (snapshot.busy || snapshot.conflict) return;
      edit(questionId, { questionId, optionId });
      if (snapshot.gate?.questions.length === 1) void submit(projection);
    },
    onFreeText(questionId: string, text?: string) {
      edit(questionId, text === undefined ? undefined : { questionId, text });
    },
  };
}

export function useDecisionGate(ref: DecisionGateRef, initial?: DecisionGate) {
  const projection = useProjection();
  const key = identity(ref);
  const controller = useMemo(() => {
    const existing = controllers.get(key);
    if (existing) return existing;
    const next = createController(ref, initial);
    controllers.set(key, next);
    return next;
  }, [key]);
  const snapshot = useSyncExternalStore(controller.subscribe, controller.read, controller.read);
  useEffect(() => {
    if (initial) controller.adopt(initial);
    else void controller.refresh(false);
  }, [controller, initial]);
  return { ...snapshot, onAnswer: (questionId: string, optionId: string) => controller.onAnswer(questionId,optionId,projection), onFreeText: controller.onFreeText,
    onSubmit: () => controller.submit(projection), onRefresh: controller.refresh };
}
