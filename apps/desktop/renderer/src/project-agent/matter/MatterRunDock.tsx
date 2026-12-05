import { FrozenExecutorBadge } from '../ExecutorIcon';
import { useEffect, useId, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterDeliverable, MatterRun } from '@peer-agent/protocol';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import { TaskCancelButton } from '../state/TaskCancellation';
import type { BotWorkIndex } from '../state/botWorkState';
import { matterRunRole, matterRunStatusLabel, runSession } from './MatterPrimitives';
import { taskExecutionLabel } from '../state/taskExecutionDuration';
import { matterRunKey } from './matterState';

export function runCompleted(run: MatterRun) {
  return ['result_ready', 'accepted', 'completed', 'succeeded'].includes(run.hostStatus ?? run.state);
}

export function MatterRunDock({ runs, workIndex, prs, onPr, onRun, loadMore, i18n }: {
  runs: readonly MatterRun[]; workIndex: BotWorkIndex; prs: readonly MatterDeliverable[];
  onPr: (pr: MatterDeliverable) => void; onRun: (run: MatterRun) => void; loadMore?: () => void; i18n: I18nRuntime;
}) {
  const [expanded, setExpanded] = useState(false);
  const [now, setNow] = useState(Date.now);
  const gridId = useId();
  const zh = i18n.locale.startsWith('zh');
  const running = runs.some(run => run.state === 'running');
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, [running]);
  const rows = runs.map(run => {
    const session = runSession(run, workIndex);
    const active = run.state === 'running';
    const done = runCompleted(run);
    const ended = Date.parse(session?.endedAt ?? session?.updatedAt ?? '');
    const elapsed = session ? taskExecutionLabel({ ...session, status: run.hostStatus ?? run.state }, active ? 'sidebar' : 'header', now, i18n) : '';
    return { run, session, active, done, ended: ended || 0, elapsed, title: matterRunRole(run, session, zh),
      status: matterRunStatusLabel(run.hostStatus || run.state, i18n) };
  });
  const ranked = rows.sort((a, b) => Number(b.active) - Number(a.active) || Number(b.done) - Number(a.done) || b.ended - a.ended);
  const extra = Math.max(0, rows.length - 3);
  function mark(row: typeof rows[number]) {
    if (row.active) return <span aria-hidden="true" className="matter-run-ring motion-spin" />;
    return <span className="matter-run-mark" data-done={row.done}><PeerIcon name={row.done ? 'check' : 'clock'} size={10} /></span>;
  }
  if (!rows.length && !prs.length) return null;
  return <div className="matter-dock">
    <div className="matter-dock-bar">{ranked.slice(0, 3).map(row => <div className="matter-run-chip" data-active={row.active} key={matterRunKey(row.run)}>
      <button type="button" className="matter-run-open" data-matter-run={matterRunKey(row.run)} title={row.title + ' · ' + row.status}
        onClick={() => onRun(row.run)}>{mark(row)}<FrozenExecutorBadge identity={row.run.runtimeIdentity} /><strong>{row.title}</strong>{!row.active && !row.done && <small>{row.status}</small>}{row.active && <small>{row.elapsed}</small>}</button>
      {row.session && <TaskCancelButton compact task={row.session} i18n={i18n} />}
    </div>)}
      {prs.map(pr => <button type="button" className="matter-pr-chip" key={pr.deliverableId} onClick={() => onPr(pr)}>
        <CraftedObjectIcon kind="pr" size={16} /><strong>{pr.label}{typeof pr.sourceRef.title === 'string' && ' · ' + pr.sourceRef.title}</strong>
      </button>)}
      {extra > 0 && <button className="matter-run-more" type="button" aria-controls={gridId} aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
        {expanded ? (zh ? '收起全部子任务' : 'Collapse subtasks') : (zh ? `+${extra} 个子任务` : `+${extra} subtasks`)}
        <PeerIcon name={expanded ? 'chevronUp' : 'chevronDown'} size={11} /></button>}
    </div>
    {expanded && extra > 0 && <div className="matter-run-grid" id={gridId}>{ranked.map((row, index) => {
      const branch = !row.run.liveIsolationLost && row.run.git?.taskBranch;
      return <div className="matter-run-tile-wrap" key={matterRunKey(row.run)}>
        <button type="button" className="matter-run-tile" data-matter-run={matterRunKey(row.run)} onClick={() => onRun(row.run)}>
        <span>{mark(row)}<FrozenExecutorBadge identity={row.run.runtimeIdentity} /><strong title={row.title}>{row.title}</strong><small>{row.elapsed}</small></span>
        <span><small title={branch || undefined}>{branch || (zh ? `第 ${row.run.followUpEpoch + 1} 轮续办` : `Follow-up round ${row.run.followUpEpoch + 1}`)}</small><small>{row.status}</small></span>
        </button>
        {index >= 3 && row.session && <TaskCancelButton compact task={row.session} i18n={i18n} />}
      </div>;
    })}</div>}
    {loadMore && <button type="button" className="matter-text-button" onClick={loadMore}>{zh ? '加载更多子任务' : 'Load more subtasks'}</button>}
  </div>;
}
