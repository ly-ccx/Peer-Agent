import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { BotModelViews, BotProfile, ProjectModelPolicy } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { readBotDetails } from './botDetails';
import { useBotSwitchFailed, useBotSwitchValue } from './useBotSwitchView';
import type { BotSwitchSlot } from './botSwitchViewCache';
import { createBotModelState, rebaseBotModelPolicy, botModelPolicyKey } from './botModelState';
import { activeBotConversationId } from './botListState';

const pendingPolicies = new Map<string, { policy: ProjectModelPolicy; base: ProjectModelPolicy | null }>();

export function useBotModels(workspaceId: string | null, profile: BotProfile | null, onProfile: (profile: BotProfile) => void, slot: BotSwitchSlot | null, generation: number) {
  const detail = useBotSwitchValue(slot, 'detail');
  const detailFailed = useBotSwitchFailed(slot, 'detail');
  const [live, setLive] = useState<{ slot: BotSwitchSlot; generation: number;
    value: NonNullable<typeof detail> }>();
  const current = detail ?? (live?.slot === slot && live?.generation === generation ? live.value : undefined);
  const [busy, setBusy] = useState(false);
  const [reading, setReading] = useState(false);
  const [pending, setPending] = useState<ProjectModelPolicy | null>(null);
  const [localReadError, setReadError] = useState('');
  const readError = localReadError || (detailFailed ? 'FAILED' : '');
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
        const confirmedId = confirmed ? activeBotConversationId(confirmed) : undefined;
        if (slot && !slot.read('detail')?.value && slot.generation() === generation
          && (!confirmed || confirmed.agentConversationId === slot.conversationId || confirmedId === slot.conversationId)) {
          setLive({ slot, generation, value: { path: result.path, pathExists: result.pathExists, profile: confirmed, modelOptions: result.modelOptions, modelViews: result.modelViews } });
        }
      },
      onProfile: profile => latest.current.onProfile(profile),
      onPending: (policy, base) => { setPending(policy); if (policy) pendingPolicies.set(workspaceId, { policy, base: base ?? null }); else pendingPolicies.delete(workspaceId); },
      onReading: reading => setReading(reading && !slot?.read('detail')?.value),
      onBusy: setBusy, onReadError: setReadError, onSaveError: setSaveError,
    });
    stateRef.current = state;
    void state.refresh();
    const focused = () => {
      readBotDetails.invalidate(workspaceId);
      void state.refresh();
    };
    window.addEventListener('focus', focused);
    return () => {
      state.stop(); if (stateRef.current === state) stateRef.current = null;
      window.removeEventListener('focus', focused);
    };
  }, [workspaceId, slot, generation]);
  const profilePolicyKey = botModelPolicyKey(profile?.modelPolicy);
  const currentPolicyKey = current?.profile ? botModelPolicyKey(current.profile.modelPolicy) : null;
  useEffect(() => {
    if (!workspaceId || busy || !currentPolicyKey || profilePolicyKey === currentPolicyKey) return;
    readBotDetails.invalidate(workspaceId);
    void stateRef.current?.refresh();
  }, [workspaceId, busy, profilePolicyKey, currentPolicyKey]);
  useEffect(() => {
    if (!workspaceId || !current?.profile) return;
    const draft = pendingPolicies.get(workspaceId);
    if (draft && botModelPolicyKey(draft.policy) === botModelPolicyKey(current.profile.modelPolicy)) {
      pendingPolicies.delete(workspaceId);
      setPending(null);
      setSaveError('');
    }
  }, [workspaceId, current?.profile]);
  const save = useCallback((modelPolicy: ProjectModelPolicy) => { intent.current++; return stateRef.current?.save(modelPolicy) ?? Promise.resolve(false); }, []);
  const reload = useCallback(() => {
    if (workspaceId) readBotDetails.invalidate(workspaceId);
    return stateRef.current?.refresh();
  }, [workspaceId]);
  const retry = useCallback(async () => {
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
  }, [workspaceId]);
  const discard = useCallback(() => {
    if (busy) return;
    intent.current++;
    if (workspaceId) pendingPolicies.delete(workspaceId);
    setPending(null);
    setSaveError('');
  }, [busy, workspaceId]);
  return useMemo(() => ({
    loaded: Boolean(current), reading, readError, saveError, pending, retry, reload, discard,
    models: current?.modelOptions ?? [], views: current?.modelViews ?? {} as BotModelViews,
    path: current?.path, pathExists: current?.pathExists, busy, error: saveError || readError, save,
  }), [current, reading, readError, saveError, pending, retry, reload, discard, busy, save]);
}

export type BotModelsControlState = ReturnType<typeof useBotModels>;
