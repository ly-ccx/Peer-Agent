import type { I18nRuntime } from '@peer-agent/i18n';
import type { MatterRun } from '@peer-agent/protocol';
import { MatterVerification } from './MatterVerification';
import { PeerIcon } from '../../ui/icons';
import { TaskCancelButton } from '../state/TaskCancellation';
import type { BotWorkIndex } from '../state/botWorkState';
import { matterRunRole, matterRunStatusLabel, runSession } from './MatterPrimitives';
import { matterRunKey } from './matterState';

const engines: Record<string, string> = { peer: 'Peer', codex: 'Codex', opencode: 'OpenCode', claude_code: 'Claude', acp: 'ACP' };

export function MatterRunDock({ runs, workspaceId, reload, workIndex, onRun, loadMore, i18n }: {
  workspaceId?: string; reload?: () => void; runs: readonly MatterRun[]; workIndex: BotWorkIndex;
  onRun: (run: MatterRun) => void; loadMore?: () => void; i18n: I18nRuntime;
}) {
  const zh = i18n.locale.startsWith('zh');
  if (!runs.length && !loadMore) return null;
  const bySession = new Map<string, MatterRun[]>();
  for (const run of runs) {
    const attempts = bySession.get(run.sessionId) ?? [];
    attempts.push(run);
    bySession.set(run.sessionId, attempts);
  }
  function renderRun(run: MatterRun) {
    const session = runSession(run, workIndex);
    const title = matterRunRole(run, session, zh);
    const runtime = run.runtimeIdentity?.runRuntimeKind ?? session?.runtimeIdentity?.runRuntimeKind;
    const engine = runtime && engines[runtime];
    const status = run.hostStatus === 'verification_failed' && (run.verificationV2 || run.legacyVerification) ? 'settled' : run.hostStatus ?? run.state;
    const failed = ['failed', 'verification_failed', 'blocked'].includes(status);
    const dot = status === 'verification_failed' ? 'verification_failed'
      : failed ? 'failed'
      : ['accepted', 'completed', 'succeeded', 'running'].includes(status) ? 'running'
      : status === 'result_ready' ? 'review'
      : status === 'waiting_user' ? 'attention' : 'waiting';
    return <div key={matterRunKey(run)} className="matter-ledger-run">
      <button type="button" className="matter-ledger-link" data-matter-run={matterRunKey(run)} onClick={() => onRun(run)}>
        <PeerIcon name="terminal" size={15} />
        <span className="matter-object-copy"><strong>{title}</strong>
          <small>{matterRunStatusLabel(status, i18n)}{failed && session?.failure?.message ? ` · ${session.failure.message}` : ''}</small>
        </span>
        {engine && <code>{engine}</code>}
        <span className="bot-work-status-dot" data-status={dot} aria-hidden="true" />
        <PeerIcon name="chevronRight" size={12} />
      </button>
      {session && <TaskCancelButton compact task={session} i18n={i18n} />}
    </div>;
  }
  return <div className="matter-ledger-run-list">
    {Array.from(bySession.values(), attempts => {
      const [latest, ...earlier] = [...attempts].sort((left, right) => right.followUpEpoch - left.followUpEpoch);
      if (!latest) return null;
      return <div key={latest.sessionId}>
        {renderRun(latest)}
        {workspaceId && reload && <MatterVerification run={latest} zh={zh} workspaceId={workspaceId} reload={reload} />}
        {earlier.length > 0 && <details className="matter-run-attempts">
          <summary><PeerIcon name="chevronRight" size={12} />{i18n.t('projectAgent.workPanel.attempts', { count: attempts.length })}</summary>
          {earlier.map(renderRun)}
        </details>}
      </div>;
    })}
    {loadMore && <button type="button" className="matter-text-button" onClick={loadMore}>
      {zh ? '加载更多子任务' : 'Load more subtasks'}</button>}
  </div>;
}
