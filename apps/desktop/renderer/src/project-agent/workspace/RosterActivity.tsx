import { useCallback } from 'react';
import type { BotListItem, GroupChatEvent, GroupChatView, PresenceSnapshot } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { formatBotListTime } from '../state/botListState';
import { stripPreviewMarkdown } from './rosterPreviewFormat';
import { useWorkspaceRead } from './workspaceRead';

function eventText(event: GroupChatEvent | null): string {
  if (!event) return '';
  const value = event.payload[event.type === 'handoff' ? 'reason' : 'text'];
  return typeof value === 'string' ? value : '';
}

export function useGroupPreview(group: GroupChatView | undefined, zh: boolean): { text: string; at?: string } {
  const read = useCallback(async () => {
    if (!group) return null;
    const result = await clientApi.projectAgentWorkspaceRequest('group.chat.window', {
      groupChatId: group.meta.id,
      limit: 25,
    });
    if (!result.ok) throw new Error(result.code);
    return [...result.events].reverse().find((event) => ['bot_message', 'user_input', 'handoff'].includes(event.type)) ?? null;
  }, [group?.meta.id, group?.latestSeq]);
  const { data, error } = useWorkspaceRead(group?.meta.id ?? 'group-preview-idle', read);
  if (!group) return { text: '' };
  if (error) return { text: zh ? '消息暂不可读' : 'Messages unavailable' };
  if (data === undefined) return { text: zh ? '读取中…' : 'Loading…' };
  const text = stripPreviewMarkdown(eventText(data)).trim();
  return { text: text || (zh ? '还没有消息' : 'No messages yet'), at: data?.at };
}

export function useGroupPreviewLine(group: GroupChatView | undefined, zh: boolean): string {
  return useGroupPreview(group, zh).text;
}

export function useRosterActivityLine(bot: BotListItem | undefined, presence: PresenceSnapshot | undefined): string {
  const workspaceId = bot?.workspaceId;
  const needsYou = presence?.state === 'needs_you';
  const read = useCallback(async () => {
    if (!workspaceId || !needsYou) return null;
    const result = await clientApi.projectMatter({
      method: 'list',
      workspaceId,
      page: { limit: 1, deliveredLimit: 1 },
    });
    if (!result.ok) throw new Error(result.code);
    return result.needsYou[0]?.waitReason || result.needsYou[0]?.title || null;
  }, [needsYou, presence?.revision, workspaceId]);
  const { data } = useWorkspaceRead(workspaceId ?? '', read);
  const current = bot?.activeSessions?.[0];
  const spoken = presence && presence.state !== 'idle' && presence.state !== 'done_recent' ? presence.activitySummary : '';
  const task = (typeof data === 'string' && data) || current?.phaseLabel || current?.title || spoken || '';
  return stripPreviewMarkdown(task).trim();
}

export function GroupRowSummary({ group, zh }: { group: GroupChatView; zh: boolean }) {
  const preview = useGroupPreview(group, zh);
  return (
    <>
      <span className="ws-copy">
        <b>{group.meta.title}</b>
        <small>{preview.text}</small>
      </span>
      <time>{formatBotListTime(preview.at ?? group.meta.updatedAt)}</time>
    </>
  );
}

export function RosterActivity({
  bot,
  presence,
  zh,
}: {
  bot?: BotListItem;
  presence?: PresenceSnapshot;
  zh: boolean;
}) {
  const task = useRosterActivityLine(bot, presence);
  return (
    <>
      {task && <p>{task}</p>}
      {presence && (
        <small className="ws-activity-counts">
          {presence.pendingApprovalCount > 0 && (
            <span>
              {zh ? '待确认' : 'Pending decisions'} · {presence.pendingApprovalCount}
            </span>
          )}
          {presence.activeRunCount > 0 && (
            <span>
              {zh ? '执行中' : 'Active runs'} · {presence.activeRunCount}
            </span>
          )}
          {presence.activeMatterCount > 0 && (
            <span>
              {zh ? '任务书' : 'Matters'} · {presence.activeMatterCount}
            </span>
          )}
        </small>
      )}
    </>
  );
}
