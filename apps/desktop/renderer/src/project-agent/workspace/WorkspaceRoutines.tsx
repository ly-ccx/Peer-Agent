import { CopyButton } from '../../ui/CopyButton';
import { runStatusLabel } from '../../automations/automationPresentation';
import { routineCycle } from './routinePresentation';
import { workPanelRelativeTime } from '../state/botWorkPanelState';
import { Switch } from '../../ui/boolean-controls/Switch';
import { useCallback, useState } from 'react';
import type { Routine, RoutineRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { collectPages, useWorkspaceRead } from './workspaceRead';
function RunHistory({
  routineId,
  name,
  zh,
  onPage,
}: {
  routineId: string;
  name: string;
  zh: boolean;
  onPage: (id: string) => void;
}) {
  const state = useWorkspaceRead(
    routineId,
    useCallback(
      () =>
        collectPages((cursor) => clientApi.projectAgentWorkspaceRequest('routine.runs', { routineId, cursor })),
      [routineId],
    ),
    clientApi.onProjectAgentRoutineChanged,
  );
  const [selection, setSelection] = useState<RoutineRun>();
  const detail = useWorkspaceRead(
    selection?.id ?? '',
    useCallback(
      () => (selection ? clientApi.automationRunsGet({ runId: selection.id }) : Promise.resolve(null)),
      [selection],
    ),
  );
  return (
    <section>
      <h3>{zh ? '运行历史' : 'Run history'}</h3>
      {state.data?.map((run) => (
        <div className="ws-line" key={run.id}>
          <button onClick={() => setSelection(run)}>
            {name} · {workPanelRelativeTime(run.scheduledFor, Date.now(), zh)} ·{' '}
            {runStatusLabel(run.status, zh ? 'zh' : 'en')}
          </button>
          {run.summary}
          {run.pageId && <button onClick={() => onPage(run.pageId!)}>{zh ? '打开文档' : 'Open document'}</button>}
        </div>
      ))}
      {state.data?.length === 0 && <p>{zh ? '暂无运行记录' : 'No runs yet'}</p>}
      {detail.data && (
        <article className="ws-run-receipt">
          <b>{runStatusLabel(detail.data.status, zh ? 'zh' : 'en')}</b>
          <p>
            {detail.data.receipt?.summary ||
              detail.data.failureReason ||
              detail.data.blockedReason ||
              detail.data.skippedReason}
          </p>
          <time>
            {new Date(detail.data.finishedAt ?? detail.data.startedAt ?? detail.data.createdAt).toLocaleString()}
          </time>
          <CopyButton
            text={detail.data.runId}
            label={zh ? '复制运行信息' : 'Copy run information'}
            zh={zh}
            showLabel
          />
        </article>
      )}
      {(state.error || detail.error) && <p role="alert">{state.error || detail.error}</p>}
    </section>
  );
}
export function WorkspaceRoutines({
  zh,
  botId,
  targetName,
  onManageSchedules,
  onWatch,
  onPage,
}: {
  zh: boolean;
  botId?: string;
  targetName: (id: string) => string;
  onManageSchedules: (id?: string) => void;
  onWatch: (botId: string, objectiveId: string) => void;
  onPage: (id: string) => void;
}) {
  const list = useWorkspaceRead(
    botId ?? 'all',
    useCallback(
      () =>
        collectPages((cursor) =>
          clientApi.projectAgentWorkspaceRequest('routine.list', {
            cursor,
            ...(botId ? { targetKind: 'bot', targetId: botId } : {}),
          }),
        ),
      [botId],
    ),
    clientApi.onProjectAgentRoutineChanged,
  );
  const [history, setHistory] = useState('');
  const [busy, setBusy] = useState('');
  const [error, setError] = useState('');
  async function act(item: Routine, run: boolean) {
    setBusy(item.id);
    setError('');
    try {
      const p = { routineId: item.id, operationId: crypto.randomUUID(), expectedRevision: item.revision };
      const result = await (run
        ? clientApi.projectAgentWorkspaceRequest('routine.run_now', p)
        : clientApi.projectAgentWorkspaceRequest('routine.toggle', { ...p, enabled: !item.enabled }));
      if (!result.ok) throw new Error(result.code);
      if (run) setHistory(item.id);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy('');
      list.refresh();
    }
  }
  return (
    <article className="ws-paper">
      <button type="button" onClick={() => onManageSchedules()}>
        {zh ? '管理计划' : 'Manage schedules'}
      </button>
      <div className="ws-routine-list">
        {list.data?.map((item) => {
          if (!('trigger' in item))
            return (
              <div className="ws-line" key={item.id}>
                <b>{item.name}</b>
                {item.sourceKind === 'project_watch' ? (
                  <button onClick={() => onWatch(item.managementRef.workspaceId, item.managementRef.objectiveId)}>
                    {zh ? '查看守望来源' : 'View watch source'}
                  </button>
                ) : (
                  <small>{zh ? '旧计划需迁移后才能编辑' : 'Migration required to edit this schedule'}</small>
                )}
              </div>
            );
          const status = item.activeRun?.status ?? item.latestRun?.status ?? item.lastRunStatus;
          const expanded = history === item.id;
          return (
            <section key={item.id} className="ws-routine">
              <div className="ws-routine-summary">
                <button
                  className="ws-routine-name"
                  aria-expanded={expanded}
                  onClick={() => setHistory(expanded ? '' : item.id)}
                >
                  <b>{item.name}</b>
                  <small
                    title={
                      item.trigger.kind === 'cron'
                        ? item.trigger.expression + ' · ' + item.trigger.timezone
                        : undefined
                    }
                  >
                    {routineCycle(item.trigger, zh)} · {targetName(item.targetId)}
                  </small>
                </button>
                <span className={`automation-pill ${status ?? ''}`}>
                  {status ? runStatusLabel(status, zh ? 'zh' : 'en') : zh ? '尚未运行' : 'No runs yet'}
                </span>
                <Switch
                  disabled={!!busy}
                  checked={item.enabled}
                  aria-label={zh ? `启用 ${item.name}` : `Enable ${item.name}`}
                  onCheckedChange={() => void act(item, false)}
                />
              </div>
              {expanded && (
                <div className="ws-routine-history">
                  {item.trigger.kind === 'cron' && (
                    <small>
                      {item.trigger.expression} · {item.trigger.timezone}
                    </small>
                  )}
                  {item.nextRunAt && (
                    <p>
                      {zh ? '下次运行' : 'Next run'} · {new Date(item.nextRunAt).toLocaleString()}
                    </p>
                  )}
                  <button disabled={!!busy} onClick={() => void act(item, true)}>
                    {zh ? '立即运行' : 'Run now'}
                  </button>
                  {item.sourceKind === 'legacy_automation' && (
                    <button onClick={() => onManageSchedules(item.id)}>{zh ? '查看计划' : 'View schedule'}</button>
                  )}
                  <RunHistory routineId={item.id} name={item.name} zh={zh} onPage={onPage} />
                </div>
              )}
            </section>
          );
        })}
      </div>
      {list.data?.length === 0 && <p>{zh ? '暂无自动任务' : 'No scheduled tasks yet'}</p>}
      {(error || list.error) && <p role="alert">{error || list.error}</p>}
    </article>
  );
}
