import type { MatterRun } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { CoordinationLog } from '../coordination/CoordinationLog';
import { formatDrawerSessionStatus, type DrawerSession } from '../state/drawerState';
import { MatterEvidence } from './MatterDetailView';
import { TaskBranchLineageDetails } from '../task-workspace/TaskBranchLineage';
import { MatterLineage } from './MatterPrimitives';

export function MatterReadOnlyRun({ workspaceId, sessionId, run, session, i18n, isZh, onEvidence }: {
  workspaceId: string; sessionId: string; run?: MatterRun; session?: DrawerSession | null;
  i18n: I18nRuntime; isZh: boolean; onEvidence: (ref: string) => void;
}) {
  return <div className="matter-detail">
    <div className="matter-detail-scroll">
      <div className="matter-detail-body">
        <section className="matter-section">
          <div className="matter-caption"><span>{isZh ? '只读历史' : 'Read-only history'}</span>
            <code>{run ? `epoch ${run.followUpEpoch}` : sessionId}</code></div>
          {run ? <>
            {run.deliveryBinding ? <dl className="bot-inspector-meta">
              <TaskBranchLineageDetails binding={run.deliveryBinding} i18n={i18n} />
            </dl> : <MatterLineage git={run.git} isZh={isZh} />}
            <p>{run.hostStatus || run.state}</p>
          </> : session ? <>
            <strong>{session.title}</strong>
            <p>{formatDrawerSessionStatus(session, i18n)}</p>
            {session.summary ? <p>{session.summary}</p> : null}
            {session.workerOutput ? <p>{session.workerOutput}</p> : null}
            {session.failure ? <p>{session.failure.message || session.failure.code}</p> : null}
            <MatterEvidence refs={session.evidenceRefs} onOpen={onEvidence} />
          </> : <p>{isZh ? '原会话暂不可读取' : 'Original session unavailable'}</p>}
          <CoordinationLog workspaceId={workspaceId} sessionId={sessionId} i18n={i18n} followUpEpoch={run?.followUpEpoch} />
        </section>
      </div>
    </div>
  </div>;
}
