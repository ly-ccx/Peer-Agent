import type { MatterRun } from '@peer-agent/protocol';
import type { BotWorkIndex } from '../state/botWorkState';
import type { DrawerSession } from '../state/drawerState';
import { WORK_SESSION_STATUSES } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterGit, MatterStatus, MatterSummary } from '@peer-agent/protocol';
import { PeerIcon, type PeerIconName } from '../../ui/icons';

const statusLabels: Record<MatterStatus | 'needsYou' | 'failed', [string, string, PeerIconName?]> = {
  needsYou: ['需你处理', 'Needs you', 'info'],
  pending: ['待处理', 'Pending', 'circle'],
  in_progress: ['进行中', 'In progress', 'loader'],
  waiting: ['等待中', 'Waiting', 'clock'],
  delivered: ['已交付', 'Delivered', 'check'],
  cancelled: ['已取消', 'Cancelled'],
  failed: ['失败', 'Failed', 'close'],
};

export function MatterBadge({ status, isZh }: { status: keyof typeof statusLabels; isZh: boolean }) {
  const [zh, en, icon] = statusLabels[status];
  return <span className="matter-badge" data-status={status}>
    {icon ? <PeerIcon name={icon} size={12} className={status === 'in_progress' ? 'motion-spin' : undefined} /> : null}
    {isZh ? zh : en}
  </span>;
}

export function matterSubline(row: MatterSummary, isZh: boolean) {
  if (row.cancelSettling) return isZh ? '取消处理中' : 'Cancelling';
  if (row.waitReason) return isZh ? `等 ${row.waitReason}` : `Waiting for ${row.waitReason}`;
  if (row.cancelReason) return row.cancelReason;
  if (row.needsYou) return isZh ? '等待你的决定' : 'Waiting for your decision';
  return ({
    pending: isZh ? '等待排期' : 'Waiting to be scheduled',
    in_progress: isZh ? '正在推进' : 'Work underway',
    waiting: isZh ? '等待唤醒' : 'Waiting to resume',
    delivered: isZh ? '查看交付产物' : 'View delivery',
    cancelled: isZh ? '保留原产物' : 'Previous outputs retained',
  })[row.status];
}

export function MatterTime({ value, isZh, now = Date.now() }: { value: string; isZh: boolean; now?: number }) {
  const date = new Date(value);
  if (!Number.isFinite(date.valueOf())) return null;
  const elapsed = Math.max(0, now - date.valueOf());
  const [amount, unit] = elapsed < 60_000 ? [0, 'second'] as const
    : elapsed < 3_600_000 ? [Math.floor(elapsed / 60_000), 'minute'] as const
      : elapsed < 86_400_000 ? [Math.floor(elapsed / 3_600_000), 'hour'] as const
        : [Math.floor(elapsed / 86_400_000), 'day'] as const;
  const text = amount === 0 ? (isZh ? '刚刚' : 'Just now')
    : new Intl.RelativeTimeFormat(isZh ? 'zh-CN' : 'en', { numeric: 'auto' }).format(-amount, unit);
  return <time dateTime={value} title={date.toLocaleString(isZh ? 'zh-CN' : 'en')}>{text}</time>;
}

export function MatterLineage({ git, isZh }: { git?: MatterGit | null; isZh: boolean }) {
  const missing = isZh ? '缺失' : 'Missing';
  const isolation = git?.isolation === 'shared' || git?.isolation === 'main_workspace'
    ? (isZh ? '主工作区' : 'Main workspace') : git?.isolation || missing;
  return <span className="matter-lineage">
    <PeerIcon name="gitBranch" size={13} /> <span>{isZh ? 'Git 分支来源' : 'Git lineage'}</span>
    <code className="matter-lineage-refs">
      <span>{git?.repo || missing} · {git?.baseBranch || missing}@{git?.baseSha?.slice(0, 8) || missing}</span>
      <span className="matter-lineage-target"><PeerIcon name="arrowRight" size={12} /><span>{git?.taskBranch || missing} ({isolation})</span></span>
    </code>
  </span>;
}

const runLabels: Record<string, readonly [string, string]> = {
  queued: ['排队中', 'Queued'], running: ['运行中', 'Running'], settled: ['已结束', 'Finished'], succeeded: ['已完成', 'Completed'], completed: ['已完成', 'Completed'],
  waiting: ['等待中', 'Waiting'], unknown: ['结果待核对', 'Outcome unconfirmed'],
  verification_failed: ['核对未通过', 'Verification failed'],
};
export function matterRunStatusLabel(status: string, i18n: I18nRuntime) {
  const known = WORK_SESSION_STATUSES.find(value => value === status);
  return known ? i18n.t(`projectAgent.chat.sessionState.${known}`)
    : runLabels[status]?.[i18n.locale.startsWith('zh') ? 0 : 1] ?? (i18n.locale.startsWith('zh') ? '状态待确认' : 'Status unconfirmed');
}

export function runSession(run: MatterRun, workIndex: BotWorkIndex): DrawerSession | undefined {
  const session = workIndex.byId.get(run.sessionId);
  return session && (session.followUpEpoch ?? 0) === run.followUpEpoch ? session : undefined;
}

export function matterRunRole(run: MatterRun, session: DrawerSession | undefined, isZh: boolean) {
  return session?.title || (run.executionMode === 'read_only_review'
    ? (isZh ? '审阅' : 'Review')
    : (run.role === 'worker' ? (isZh ? '协作助手' : 'Worker') : run.role));
}

export function matterRunModel(session: DrawerSession | undefined, isZh: boolean) {
  return [session?.modelLabel || (isZh ? '模型缺失' : 'Model unavailable'),
    session?.modelEffort || (isZh ? '强度缺失' : 'Effort unavailable')].join(' · ');
}
