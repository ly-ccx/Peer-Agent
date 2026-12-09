import type { BotListItem, GroupChatView } from '@peer-agent/protocol';
import { BotAvatar } from '../BotAvatar';
import { useBotAvatarRuntime } from '../botChannelCatalog';

function MemberAvatar({ item }: { readonly item: BotListItem }) {
  const runtime = useBotAvatarRuntime(item.profile, item.activeRuntimeBinding);
  return (
    <BotAvatar
      {...runtime}
      avatar={item.profile.avatar}
      label={item.profile.displayName}
      workspaceId={item.workspaceId}
    />
  );
}

export function WorkspaceAvatar({
  members,
  group,
  tile = false,
  className,
}: {
  members: readonly BotListItem[];
  group?: GroupChatView;
  tile?: boolean;
  className?: string;
}) {
  const cats = group
    ? group.meta.memberBotIds.map((id) => members.find((bot) => bot.workspaceId === id)).filter((bot) => !!bot)
    : members;
  const frame = group ? (tile ? 'ws-collage' : 'ws-stack') : 'ws-avatar';
  return (
    <span className={className ? `${frame} ${className}` : frame}>
      {cats.slice(0, group ? 3 : 1).map((item) => (
        <MemberAvatar key={item.workspaceId} item={item} />
      ))}
      {group && tile && <small>+{group.meta.memberBotIds.length}</small>}
    </span>
  );
}
