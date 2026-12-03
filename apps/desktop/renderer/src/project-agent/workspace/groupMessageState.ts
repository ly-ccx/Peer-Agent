import type { GroupChatEvent, GroupChatMention } from '@peer-agent/protocol';

export function groupApprovalOwner(event: GroupChatEvent, groupId: string) {
  const { workspaceId, conversationId, approvalId, groupChatId, turnId } = event.payload;
  if (
    event.type !== 'approval_ref' ||
    typeof workspaceId !== 'string' ||
    !workspaceId ||
    workspaceId !== event.authorBotId ||
    groupChatId !== groupId ||
    event.groupId !== groupId ||
    !turnId ||
    turnId !== event.turnId ||
    typeof conversationId !== 'string' ||
    !conversationId ||
    typeof approvalId !== 'string' ||
    !approvalId
  ) {
    return null;
  }
  return { workspaceId, conversationId, approvalId };
}

/** Only an unchanged token keeps its Bot identity. Offsets use the same UTF-16 units as the composer. */
export function editMentions(
  previous: string,
  next: string,
  mentions: readonly GroupChatMention[],
): GroupChatMention[] {
  let prefix = 0;
  while (prefix < previous.length && prefix < next.length && previous[prefix] === next[prefix]) prefix++;
  let suffix = 0;
  while (
    suffix < previous.length - prefix &&
    suffix < next.length - prefix &&
    previous[previous.length - 1 - suffix] === next[next.length - 1 - suffix]
  )
    suffix++;
  const shift = next.length - previous.length;
  return mentions.flatMap((mention) => {
    if (mention.end <= prefix) return [mention];
    if (mention.start >= previous.length - suffix)
      return [{ ...mention, start: mention.start + shift, end: mention.end + shift }];
    return [];
  });
}
