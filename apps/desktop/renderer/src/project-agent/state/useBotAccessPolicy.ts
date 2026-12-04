import { useEffect, useRef, useState } from 'react';
import type { BotAccessPolicyReadRequest, LocalAccessLevel } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { beginBotSwitchAccessRead } from './botSwitchAccess';
import { useBotSwitchSlot } from './useBotSwitchView';
import { createBotAccessPolicyState, type AccessControlSnapshot } from './botAccessPolicyState';

export function useBotAccessPolicy(request: BotAccessPolicyReadRequest) {
  const slot = useBotSwitchSlot(request.workspaceId);
  const identity = slot?.readingIdentity() ?? request.workspaceId ?? request.conversationId ?? '';
  const [state, setState] = useState<AccessControlSnapshot & { identity: string }>({ identity: '', view: null, busy: false, error: false, loading: true });
  const control = useRef<ReturnType<typeof createBotAccessPolicyState> | null>(null);
  useEffect(() => {
    if (!request.workspaceId && !request.conversationId) return;
    let selected = true;
    const isSelected = () => selected;
    const controller = createBotAccessPolicyState({ request,
      read: async payload => {
        const ticket = slot && beginBotSwitchAccessRead(slot, isSelected);
        try {
          const result = await clientApi.projectAgentReadAccessPolicy(payload);
          ticket?.commit(result);
          return result;
        } catch (error) { ticket?.fail(); throw error; }
      },
      write: async payload => {
        const result = await clientApi.projectAgentUpdateAccessPolicy(payload);
        if (result.ok && slot?.readingIdentity() === identity) beginBotSwitchAccessRead(slot, isSelected).commit(result);
        return result;
      },
      publish: snapshot => setState({ ...snapshot, identity }),
    });
    control.current = controller;
    void controller.refresh();
    const off = clientApi.onProjectAgentChanged(event => {
      if (!request.workspaceId || !event.workspaceIds?.length || event.workspaceIds.includes(request.workspaceId)) void controller.refresh();
    });
    const focus = () => void controller.refresh();
    window.addEventListener('focus', focus);
    return () => { selected = false; controller.stop(); off?.(); window.removeEventListener('focus', focus); };
  }, [request.workspaceId, request.conversationId, slot, identity]);
  const current = state.identity === identity ? state : { view: null, busy: false, error: false, loading: true };
  return { ...current, view: current.view ?? slot?.read('access')?.value ?? null,
    save: (level: LocalAccessLevel) => control.current?.save(level), refresh: () => control.current?.refresh() };
}
