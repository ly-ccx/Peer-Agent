import { useCallback, useEffect, useRef, useState } from 'react';
import type { BotModelViews, BotProfile, ProjectModelPolicy } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { readBotDetails } from './botDetails';
import { useBotSwitchValue } from './useBotSwitchView';
import type { BotSwitchSlot } from './botSwitchViewCache';
import { createBotModelState, rebaseBotModelPolicy, botModelPolicyKey } from './botModelState';

const pendingPolicies = new Map<string, { policy: ProjectModelPolicy; base: ProjectModelPolicy | null }>();

export function useBotModels(workspaceId: string | null, profile: BotProfile | null, onProfile: (profile: BotProfile) => void, slot: BotSwitchSlot | null, generation: number) {
  const detail = useBotSwitchValue(slot, 'detail');
  const [live, setLive] = useState<{ slot: BotSwitchSlot; generation: number;
    value: NonNullable<typeof detail> }>();
  const current = detail ?? (live?.slot === slot && live?.generation === generation ? live.value : undefined);
  const [busy, setBusy] = useState(false);
  const [reading, setReading] = useState(false);
  const [pending, setPending] = useState<ProjectModelPolicy | null>(null);
  const [readError, setReadError] = useState('');
  const [saveError, setSaveError] = useState('');
  const stateRef = useRef<ReturnType<typeof createBotModelState> | null>(null);
  const intent = useRef(0), retrying = useRef(false);
  const latest = useRef({ profile, onProfile });
  latest.current = { profile, onProfile };
  useEffect(() => {
    intent.current++; retrying.current = false;
    setBusy(false); setReadError(''); setSaveError(''); setReading(Boolean(workspaceId && !slot?.read('detail')?.value));
    setPending(workspaceId ? pendingPolicies.get(workspaceId)?.policy ?? null : null);
    if (!workspaceId) return;
    let first = true;
    const state = createBotModelState({
      read: () => {
        const fresh = first && (generation === 0 || !slot?.read('detail')?.value);
        first = false;
        return readBotDetails(workspaceId, fresh);
      },
      write: modelPolicy => clientApi.projectAgentUpdateProfile({ workspaceId, modelPolicy }),
      policy: () => latest.current.profile?.modelPolicy,
      onData: result => {
        const confirmed = result.profile ?? result.item?.profile;
        if (slot && !slot.read('detail')?.value && slot.generation() === generation
          && (!confirmed || confirmed.agentConversationId === slot.conversationId)) {
          setLive({ slot, generation, value: { path: result.path, modelOptions: result.modelOptions, modelViews: result.modelViews } });
        }
        const draft = pendingPolicies.get(workspaceId);
        if (draft && result.profile && botModelPolicyKey(draft.policy) === botModelPolicyKey(result.profile.modelPolicy)) { pendingPolicies.delete(workspaceId); setPending(null); setSaveError(''); }
      },
      onProfile: profile => latest.current.onProfile(profile),
      onPending: (policy, base) => { setPending(policy); if (policy) pendingPolicies.set(workspaceId, { policy, base: base ?? null }); else pendingPolicies.delete(workspaceId); },
      onReading: reading => setReading(reading && !slot?.read('detail')?.value),
      onBusy: setBusy, onReadError: setReadError, onSaveError: setSaveError,
    });
    stateRef.current = state;
    void state.refresh();
    const off = clientApi.onProjectAgentChanged(event => {
      if (!event.workspaceIds?.length || event.workspaceIds.includes(workspaceId)) void state.refresh();
    });
    const focused = () => void state.refresh();
    window.addEventListener('focus', focused);
    return () => {
      state.stop(); if (stateRef.current === state) stateRef.current = null;
      off?.(); window.removeEventListener('focus', focused);
    };
  }, [workspaceId, slot, generation]);
  const save = useCallback((modelPolicy: ProjectModelPolicy) => { intent.current++; return stateRef.current?.save(modelPolicy) ?? Promise.resolve(false); }, []);
  const reload = useCallback(() => stateRef.current?.refresh(), []);
  const retry = async () => {
    const draft = workspaceId ? pendingPolicies.get(workspaceId) : null, target = stateRef.current;
    if (!workspaceId || !draft || !target || retrying.current) return false;
    const ticket = ++intent.current;
    retrying.current = true; setReading(true);
    try {
      readBotDetails.invalidate(workspaceId);
      const got = await readBotDetails(workspaceId, true);
      if (stateRef.current !== target || ticket !== intent.current) return false;
      if (!got.ok || !got.profile) { setReadError(got.code || 'FAILED'); return false; }
      setReadError(''); latest.current.onProfile(got.profile);
      return await target.save(rebaseBotModelPolicy(draft.base, draft.policy, got.profile.modelPolicy), got.profile.modelPolicy ?? null);
    } catch { if (stateRef.current === target && ticket === intent.current) setReadError('FAILED'); return false; }
    finally { if (stateRef.current === target) { retrying.current = false; setReading(false); } }
  };
  const discard = () => { if (busy) return; intent.current++; if (workspaceId) pendingPolicies.delete(workspaceId); setPending(null); setSaveError(''); };
  return { loaded: Boolean(current), reading, readError, saveError, pending, retry, reload, discard,
    models: current?.modelOptions ?? [], views: current?.modelViews ?? {} as BotModelViews,
    path: current?.path, busy, error: saveError || readError, save };
}

export type BotModelsControlState = ReturnType<typeof useBotModels>;
