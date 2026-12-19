import { useCallback, useEffect, useState } from 'react';
import type { BotTeam } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { DIRECTORY_COALESCE_MS, startPresenceSync, type PresenceSyncState } from './presenceSync';
import { collectPages, useWorkspaceRead } from './workspaceRead';

const groups = () =>
  collectPages((cursor) => clientApi.projectAgentWorkspaceRequest('group.chat.list', { archived: false, cursor, limit: 100 }));

const teams = async () => {
  const result = await clientApi.projectAgentBotTeamsGet();
  if (!result.ok) throw new Error(result.code);
  return result;
};

function usePresenceDirectory(): PresenceSyncState {
  const [state, setState] = useState<PresenceSyncState>({});
  useEffect(
    () =>
      startPresenceSync({
        fetchSnapshot: (params) =>
          clientApi.projectAgentWorkspaceRequest('presence.snapshot', params),
        subscribe: clientApi.onProjectAgentPresenceChanged,
        onState: setState,
      }),
    [],
  );
  return state;
}

export function useWorkspaceDirectory() {
  const chats = useWorkspaceRead('groups', groups, clientApi.onProjectAgentGroupChatChanged, {
    coalesceMs: DIRECTORY_COALESCE_MS,
  });
  const states = usePresenceDirectory();
  const team = useWorkspaceRead('teams', teams, clientApi.onProjectAgentBotTeamsChanged, {
    coalesceMs: DIRECTORY_COALESCE_MS,
  });
  const toggle = useCallback(
    async (group: BotTeam) => {
      if (!team.data) return;
      const result = await clientApi.projectAgentBotTeamsUpdate({
        expectedRevision: team.data.revision,
        operationId: crypto.randomUUID(),
        groups: team.data.groups.map((item) =>
          item.id === group.id ? { ...item, collapsed: !item.collapsed } : item,
        ),
      });
      team.refresh();
      if (!result.ok) throw new Error(result.code);
    },
    [team],
  );
  const assignTeam = useCallback(async (workspaceId: string, teamId: string | null) => {
    const current = team.data;
    if (!current) return;
    const groups = current.groups.map((group) => {
      const remaining = group.memberBotIds.filter((id) => id !== workspaceId);
      const next = group.id === teamId
        ? (group.memberBotIds.includes(workspaceId) ? group.memberBotIds : [...group.memberBotIds, workspaceId])
        : remaining;
      const same = next.length === group.memberBotIds.length && next.every((id, index) => id === group.memberBotIds[index]);
      return same ? group : { ...group, memberBotIds: next };
    });
    if (groups.every((group, index) => group === current.groups[index])) return;
    const result = await clientApi.projectAgentBotTeamsUpdate({
      expectedRevision: current.revision,
      operationId: crypto.randomUUID(),
      groups,
    });
    team.refresh();
    if (!result.ok) throw new Error(result.code);
  }, [team]);
  return {
    chats,
    states: states.data,
    teams: team.data?.groups ?? [],
    toggle,
    assignTeam,
    error: chats.error || states.error || team.error,
  };
}
export type Directory = ReturnType<typeof useWorkspaceDirectory>;
