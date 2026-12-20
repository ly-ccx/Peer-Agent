import { CopyButton } from '../../ui/CopyButton';
import { PeerIcon } from '../../ui/icons';
import type { MatterRun } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { CoordinationLog } from '../coordination/CoordinationLog';
import { formatDrawerSessionStatus, type DrawerSession } from '../state/drawerState';
import { MatterEvidence } from './MatterEvidence';
import { TaskBranchLineageDetails } from '../task-workspace/TaskBranchLineage';
import { matterRunStatusLabel, MatterLineage } from './MatterPrimitives';

export function MatterReadOnlyRun({ workspaceId, sessionId, run, session, i18n, isZh, onEvidence }: {
  workspaceId: string; sessionId: string; run?: MatterRun; session?: DrawerSession | null;
  i18n: I18nRuntime; isZh: boolean; onEvidence: (ref: string) => void;
}) {
  const diagnostics = JSON.stringify({ sessionId, followUpEpoch: run?.followUpEpoch, hostStatus: run?.hostStatus,
    state: run?.state, git: run?.git, deliveryBinding: run?.deliveryBinding }, null, 2);
  return <div className="matter-detail">
    <div className="matter-detail-scroll">
      <div className="matter-detail-body">
        <section className="matter-section">
          <div className="matter-caption"><span>{isZh ? '只读历史' : 'Read-only history'}</span>
            <span>{run && (isZh ? `第 ${run.followUpEpoch + 1} 轮续办` : `Follow-up round ${run.followUpEpoch + 1}`)}</span></div>
          {run ? <>
            <p>{matterRunStatusLabel(run.hostStatus || run.state, i18n)}</p>
            <details className="matter-technical"><summary><PeerIcon name="chevronRight" size={13} />{isZh ? '技术信息' : 'Technical information'}</summary>
            <CopyButton text={diagnostics} zh={isZh} showLabel label={isZh ? '复制技术信息' : 'Copy technical information'} />
            <pre>{diagnostics}</pre>
            {run.deliveryBinding ? <dl className="bot-inspector-meta">
              <TaskBranchLineageDetails binding={run.deliveryBinding} i18n={i18n} />
            </dl> : <MatterLineage git={run.git} isZh={isZh} />}
            </details>
          </> : session ? <>
            <strong>{session.title}</strong>
            <p>{formatDrawerSessionStatus(session, i18n)}</p>
            {session.summary ? <p>{session.summary}</p> : null}
            {session.workerOutput ? <p>{session.workerOutput}</p> : null}
            {session.failure ? <p>{session.failure.message || session.failure.code}</p> : null}
            <MatterEvidence i18n={i18n} owner={session.title} refs={session.evidenceRefs} onOpen={onEvidence}
              context={{ workspaceId, matterId: session.matterId ?? undefined,
                task: session.planId ? { sessionId, planId: session.planId } : undefined }} />
          </> : <p>{isZh ? '原会话暂不可读取' : 'Original session unavailable'}</p>}
          <CoordinationLog workspaceId={workspaceId} sessionId={sessionId} i18n={i18n} followUpEpoch={run?.followUpEpoch} />
        </section>
      </div>
    </div>
  </div>;
}
