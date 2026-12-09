import { isGlobalBotProfile, type GroupChatView } from '@peer-agent/protocol';
import { useConfirm } from '../../app/components/ConfirmProvider';
import { clientApi } from '../../clientApi';
import { readBotDetails } from '../state/botDetails';
import type { RosterCommands } from './rosterCommands';
import type { Directory } from './workspaceDirectory';

export function useRosterCommands(input: {
  readonly zh: boolean;
  readonly directory: Directory;
  readonly openBot: (workspaceId: string) => void;
  readonly openGroup: (id: string) => void;
  readonly reloadBots: () => void;
  readonly requestConversation: (workspaceId: string, conversationId: string) => void;
  readonly openDrawer: (workspaceId: string, tab: 'general' | 'brain') => void;
  readonly editGroup: (group: GroupChatView) => void;
  readonly onDeleted: (workspaceId: string) => void;
  readonly clearGroup: (id: string) => void;
}): RosterCommands {
  const confirm = useConfirm();
  const { zh, directory } = input;
  return {
    async newConversation({ bot, group }) {
      if (group) {
        const result = await clientApi.projectAgentWorkspaceRequest('group.chat.newConversation', {
          groupChatId: group.meta.id,
          expectedRevision: group.meta.revision,
          operationId: crypto.randomUUID(),
        });
        if (!result.ok) throw new Error(result.code);
        directory.chats.refresh();
        input.openGroup(group.meta.id);
        return;
      }
      if (!bot) return;
      input.openBot(bot.workspaceId);
      if (isGlobalBotProfile(bot.profile)) {
        const result = await clientApi.projectAgentNewConversation({ workspaceId: bot.workspaceId });
        if (!result.ok) throw new Error(result.code);
        const root = bot.profile.agentConversationId;
        if (root) input.requestConversation(bot.workspaceId, root);
        input.reloadBots();
        return;
      }
      const result = await clientApi.projectAgentCreateDirectConversation({ workspaceId: bot.workspaceId });
      if (!result.ok) throw new Error(result.code);
      input.requestConversation(bot.workspaceId, result.conversationId);
      input.reloadBots();
    },
    async markRead(workspaceId) {
      const result = await clientApi.projectAgentMarkRead({ workspaceId });
      if (!result.ok) throw new Error(result.code || 'mark-read');
      input.reloadBots();
    },
    openSettings(workspaceId, tab) {
      input.openDrawer(workspaceId, tab);
    },
    moveToTeam(workspaceId, teamId) {
      return directory.assignTeam(workspaceId, teamId);
    },
    async openDirectory(target) {
      const opened = await clientApi.openPath(target, target, { mode: 'reveal', target: 'self' });
      if (!opened.ok) throw new Error('open-path');
    },
    async copyPath(target) {
      await navigator.clipboard.writeText(target);
      return true;
    },
    async deleteBot(bot) {
      const name = bot.profile.displayName;
      const accepted = await confirm({
        title: zh ? '删除机器人' : 'Delete bot',
        message: zh
          ? `删除「${name}」只会解除这台机器人与 Peer 的绑定，不会删除本地代码或项目文件。`
          : `Delete “${name}” only unbinds this bot from Peer. Local code and project files stay on disk.`,
        confirmText: zh ? '删除机器人' : 'Delete bot',
        cancelText: zh ? '取消' : 'Cancel',
        tone: 'danger',
      });
      if (!accepted) return;
      const result = await clientApi.projectAgentDelete({
        workspaceId: bot.workspaceId,
        confirmManaged: bot.profile.managed === true,
      });
      if (!result.ok) throw new Error(result.code || 'delete');
      input.onDeleted(bot.workspaceId);
    },
    editGroup(group) {
      input.editGroup(group);
    },
    async archiveGroup(group) {
      const name = group.meta.title;
      const accepted = await confirm({
        title: zh ? '归档群聊' : 'Archive group',
        message: zh
          ? `归档「${name}」后，这条群聊会离开侧栏，已有对话仍会保留。`
          : `Archive “${name}”? It leaves the sidebar, and the conversation stays saved.`,
        confirmText: zh ? '归档' : 'Archive',
        cancelText: zh ? '取消' : 'Cancel',
        tone: 'danger',
      });
      if (!accepted) return;
      const result = await clientApi.projectAgentWorkspaceRequest('group.chat.archive', {
        groupChatId: group.meta.id,
        expectedRevision: group.meta.revision,
        operationId: crypto.randomUUID(),
      });
      if (!result.ok) throw new Error(result.code);
      directory.chats.refresh();
      input.clearGroup(group.meta.id);
    },
    async resolvePath(workspaceId) {
      const result = await readBotDetails(workspaceId);
      return result.ok && result.path ? result.path : null;
    },
  };
}
