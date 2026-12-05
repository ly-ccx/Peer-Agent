import { useCallback } from 'react';
import type { BotTeam } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { collectPages, useWorkspaceRead } from './workspaceRead';
const groups = () =>
  collectPages((cursor) => clientApi.projectAgentWorkspaceRequest('group.chat.list', { archived:false,cursor, limit: 100 }));
const presence = async () => {
  const result = await clientApi.projectAgentWorkspaceRequest('presence.snapshot', {});
  if (!result.ok) throw new Error(result.code);
  return new Map(result.snapshots.map((item) => [item.entityKind + ':' + item.entityId, item]));
};
const teams = async () => {
  const result = await clientApi.projectAgentBotTeamsGet();
  if (!result.ok) throw new Error(result.code);
  return result;
};
export function useWorkspaceDirectory() {
  const chats = useWorkspaceRead('groups', groups, clientApi.onProjectAgentGroupChatChanged);
  const states = useWorkspaceRead('presence', presence, clientApi.onProjectAgentPresenceChanged);
  const team = useWorkspaceRead('teams', teams, clientApi.onProjectAgentBotTeamsChanged);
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
  return {
    chats,
    states: states.data,
    teams: team.data?.groups ?? [],
    toggle,
    error: chats.error || states.error || team.error,
  };
}
export type Directory = ReturnType<typeof useWorkspaceDirectory>;
