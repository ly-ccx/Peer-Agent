import type { BotListItem, GroupChatView } from '@peer-agent/protocol';

/** Real roster operations. Missing methods are omitted from the menu instead of rendered as dead buttons. */
export interface RosterCommands {
  newConversation?(target: { readonly bot?: BotListItem; readonly group?: GroupChatView }): Promise<void>;
  markRead?(workspaceId: string): Promise<void>;
  openSettings?(workspaceId: string, tab: 'general' | 'brain'): void;
  moveToTeam?(workspaceId: string, teamId: string | null): Promise<void>;
  openDirectory?(path: string): Promise<void>;
  copyPath?(path: string): Promise<boolean>;
  deleteBot?(bot: BotListItem): Promise<void>;
  editGroup?(group: GroupChatView): void;
  archiveGroup?(group: GroupChatView): Promise<void>;
  resolvePath?(workspaceId: string): Promise<string | null>;
}
