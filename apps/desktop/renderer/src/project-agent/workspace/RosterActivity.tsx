import { useCallback } from 'react';
import type { BotListItem, GroupChatView, PresenceSnapshot } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { formatBotListTime } from '../state/botListState';
import { useWorkspaceRead } from './workspaceRead';

export function GroupRowSummary({ group, zh }: { group: GroupChatView; zh: boolean }) {
  const read = useCallback(async () => {
    const result = await clientApi.projectAgentWorkspaceRequest('group.chat.window', {
      groupChatId: group.meta.id,
      limit: 25,
    });
    if (!result.ok) throw new Error(result.code);
    return [...result.events]
      .reverse()
      .find((event) => ['bot_message', 'user_input', 'handoff'].includes(event.type)) ?? null;
  }, [group.meta.id, group.latestSeq]);
  const { data, error } = useWorkspaceRead(group.meta.id, read);
  const last = data?.payload;
  const summary = last && (data.type === 'handoff' ? last.reason : last.text);
  return (
    <>
      <span className="ws-copy">
        <b>{group.meta.title}</b>
        <small>{error ? (zh ? '消息暂不可读' : 'Messages unavailable') : data === undefined ? (zh ? '读取中…' : 'Loading…') : typeof summary === 'string' ? summary : zh ? '还没有消息' : 'No messages yet'}</small>
      </span>
      <time>{formatBotListTime(data?.at ?? group.meta.updatedAt)}</time>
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
    return result.needsYou[0]?.waitReason || result.needsYou[0]?.title;
  }, [workspaceId, needsYou, presence?.revision]);
  const { data } = useWorkspaceRead(workspaceId ?? '', read);
  const current = bot?.activeSessions?.[0];
  const task = data || current?.phaseLabel || current?.title;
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
