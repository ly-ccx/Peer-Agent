import { useCallback, useState } from 'react';
import type { Routine, RoutineRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { collectPages, useWorkspaceRead } from './workspaceRead';
function RunHistory({ routineId, zh }: { routineId: string; zh: boolean }) {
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
            {new Date(run.scheduledFor).toLocaleString()} · {run.status}
          </button>
          {run.summary}
        </div>
      ))}
      {state.data?.length === 0 && <p>{zh ? '暂无运行记录' : 'No runs yet'}</p>}
      {detail.data && (
        <article className="ws-run-receipt">
          <b>{detail.data.status}</b>
          <p>
            {detail.data.receipt?.summary ||
              detail.data.failureReason ||
              detail.data.blockedReason ||
              detail.data.skippedReason}
          </p>
          <time>
            {new Date(detail.data.finishedAt ?? detail.data.startedAt ?? detail.data.createdAt).toLocaleString()}
          </time>
          <code>{detail.data.runId}</code>
        </article>
      )}
      {(state.error || detail.error) && <p role="alert">{state.error || detail.error}</p>}
    </section>
  );
}
export function WorkspaceRoutines({ zh, botId, targetName, onManageSchedules }: {
  zh: boolean; botId?: string; targetName: (id: string) => string; onManageSchedules: () => void;
}) {
  const list = useWorkspaceRead(
    botId ?? 'all',
    useCallback(() => collectPages(cursor => clientApi.projectAgentWorkspaceRequest('routine.list', {
      cursor, ...(botId ? { targetKind: 'bot', targetId: botId } : {}),
    })), [botId]),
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
      <button type="button" onClick={onManageSchedules}>{zh ? '管理计划' : 'Manage schedules'}</button>
      {list.data && list.data.length > 0 && (
        <div className="ws-table-scroll">
          <table className="ws-routines">
            <thead>
              <tr>
                {(zh
                  ? ['自动化', '目标', '触发频率', '最近状态', '下次唤醒', '操作']
                  : ['Automation', 'Target', 'Trigger', 'Latest status', 'Next wake', 'Actions']
                ).map((label) => (
                  <th key={label} scope="col">
                    {label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {list.data.map((item) =>
                'trigger' in item ? (
                  <tr key={item.id}>
                    <th scope="row">{item.name}</th>
                    <td>{targetName(item.targetId)}</td>
                    <td>
                      {item.trigger.kind === 'cron'
                        ? item.trigger.expression + ' ' + item.trigger.timezone
                        : item.trigger.kind === 'interval_secs'
                          ? item.trigger.seconds + ' s'
                          : item.trigger.kind === 'manual'
                            ? zh
                              ? '手动'
                              : 'Manual'
                            : zh
                              ? '事件'
                              : 'Event'}
                    </td>
                    <td>{item.lastRunStatus ?? '—'}</td>
                    <td>{item.nextRunAt ? new Date(item.nextRunAt).toLocaleString() : '—'}</td>
                    <td>
                      <div className="ws-actions">
                        <button
                          disabled={!!busy}
                          role="switch"
                          aria-checked={item.enabled}
                          onClick={() => void act(item, false)}
                        >
                          {item.enabled ? (zh ? '已启用' : 'Enabled') : zh ? '已停用' : 'Disabled'}
                        </button>
                        <button disabled={!!busy} onClick={() => void act(item, true)}>
                          {zh ? '立即运行' : 'Run now'}
                        </button>
                        <button onClick={() => setHistory(item.id)}>{zh ? '历史' : 'History'}</button>
                      </div>
                    </td>
                  </tr>
                ) : (
                  <tr key={item.id}>
                    <th scope="row">{item.name}</th>
                    <td colSpan={5}>
                      {item.sourceKind === 'project_watch'
                        ? zh
                          ? 'Watch · 只读'
                          : 'Watch · Read only'
                        : item.diagnostic}
                    </td>
                  </tr>
                ),
              )}
            </tbody>
          </table>
        </div>
      )}
      {list.data?.length === 0 && <p>{zh ? '暂无自动化' : 'No automations'}</p>}
      {history && <RunHistory key={history} routineId={history} zh={zh} />}
      {(error || list.error) && <p role="alert">{error || list.error}</p>}
    </article>
  );
}
