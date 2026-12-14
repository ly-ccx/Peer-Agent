import { FrozenExecutorBadge } from './ExecutorIcon';
import { memo } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { formatBotListTime } from './state/botListState';
import { sidebarSubtaskOwner } from './state/sidebarSubtasks';
import type { SidebarTaskEntry } from './state/botNavigationState';
import { workerStatus } from './state/workerStatus';
import { TaskExecutionDuration } from './TaskExecutionDuration';

const DEFAULT_VISIBLE = 4;

export interface BotSidebarTasksProps {
  readonly id?: string;
  readonly workspaceId: string;
  readonly botName: string;
  readonly tasks: readonly SidebarTaskEntry[];
  readonly total: number;
  readonly activeSessionId: string | null;
  readonly expandedMore: boolean;
  readonly i18n: I18nRuntime;
  readonly onOpenTask?: (workspaceId: string, sessionId: string) => void;
  readonly onToggleMore?: (workspaceId: string) => void;
}

export const BotSidebarTasks = memo(function BotSidebarTasks({
  id,
  workspaceId,
  botName,
  tasks,
  total,
  activeSessionId,
  expandedMore,
  i18n,
  onOpenTask,
  onToggleMore,
}: BotSidebarTasksProps) {
  if (tasks.length === 0) return null;
  const isZh = i18n.locale.startsWith('zh');
  const visible = expandedMore ? tasks : tasks.slice(0, DEFAULT_VISIBLE);
  const hiddenCount = Math.max(0, total - DEFAULT_VISIBLE);

  return (
    <div
      id={id}
      className="bot-sidebar-tasks"
      role="group"
      aria-label={sidebarSubtaskOwner(i18n, botName, total)}
    >
      {visible.map((task) => {
        const visual = workerStatus(task, i18n);
        const selected = activeSessionId === task.sessionId;
        const label = `${task.title} · ${visual.text}`;
        const className = `bot-sidebar-task${selected ? ' is-selected' : ''}`;
        const hasExternalExecutor = Boolean(
          task.runtimeIdentity?.runRuntimeKind && task.runtimeIdentity.runRuntimeKind !== 'peer',
        );
        const body = <>
          {hasExternalExecutor ? (
            <span className="bot-sidebar-task-executor" aria-hidden="true">
              <FrozenExecutorBadge identity={task.runtimeIdentity} />
              <span className="bot-subtask-glyph bot-subtask-glyph--badge" aria-hidden="true" />
            </span>
          ) : <span className="bot-subtask-glyph" aria-hidden="true" />}
          <span className="bot-sidebar-task-title">{task.title}</span>
          <TaskExecutionDuration surface="sidebar" timing={task} i18n={i18n} fallback={formatBotListTime(task.updatedAt)} />
        </>;
        return onOpenTask ? (
          <button
            key={task.sessionId}
            type="button"
            className={className}
            data-session-id={task.sessionId}
            data-task-tone={visual.tone}
            title={label}
            aria-label={label}
            aria-current={selected ? 'page' : undefined}
            onClick={event => { event.stopPropagation(); onOpenTask(workspaceId, task.sessionId); }}
          >
            {body}
          </button>
        ) : <div key={task.sessionId} className={className} data-task-tone={visual.tone}>{body}</div>;
      })}
      {onToggleMore && tasks.length > DEFAULT_VISIBLE ? (
        <button
          type="button"
          className="bot-sidebar-task-more"
          aria-expanded={expandedMore}
          onClick={(event) => {
            event.stopPropagation();
            onToggleMore(workspaceId);
          }}
        >
          {expandedMore
            ? (isZh ? '收起部分任务' : 'Show fewer')
            : (isZh ? `再显示 ${hiddenCount} 个任务` : `Show ${hiddenCount} more`)}
        </button>
      ) : null}
    </div>
  );
});
