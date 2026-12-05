import { executorKindFromRuntime } from '../ExecutorIcon';
import type { BotListItem, GroupChatView } from '@peer-agent/protocol';
import { BotAvatar } from '../BotAvatar';

export function WorkspaceAvatar({
  members,
  group,
  tile = false,
}: {
  members: readonly BotListItem[];
  group?: GroupChatView;
  tile?: boolean;
}) {
  const cats = group
    ? group.meta.memberBotIds.map((id) => members.find((bot) => bot.workspaceId === id)).filter((bot) => !!bot)
    : members;
  return (
    <span className={group ? (tile ? 'ws-collage' : 'ws-stack') : 'ws-avatar'}>
      {cats.slice(0, group ? 3 : 1).map((item) => (
        <BotAvatar
          key={item.workspaceId}
          executorKind={executorKindFromRuntime(item.profile.runtimeBinding?.kind, item.profile.runtimeBinding?.acpProductId)} avatar={item.profile.avatar}
          label={item.profile.displayName}
          workspaceId={item.workspaceId}
        />
      ))}
      {group && tile && <small>+{group.meta.memberBotIds.length}</small>}
    </span>
  );
}
