import { CopyButton } from '../../ui/CopyButton';
import { memo, useRef } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { PeerIcon } from '../../ui/icons';
import { useInteractionLayer } from '../../app/hooks/useInteractionLayer';
import type { DrawerSession } from '../state/drawerState';
import type { FrozenTaskModel } from './frozenTaskModel';
import { verdictStrip } from './verdictStrip';
import type { TaskReportState } from '../state/taskDetailState';
import type { TaskConversationContext, TaskConversationRequest } from '../state/taskConversationState';
import { TaskVerification } from '../drawer/TaskVerification';
import { CoordinationDetails } from '../drawer/CoordinationDetails';
import { EvidencePreview } from '../drawer/EvidencePreview';
import { TaskBranchLineageDetails } from './TaskBranchLineage';
import '../styles/bot-task-detail.css';

export type InspectorTab = 'brief' | 'verdict' | 'coordination';

export interface TaskEvidenceInspectorProps {
  readonly id: string;
  readonly overlay: boolean;
  readonly workspaceId: string;
  readonly session: DrawerSession;
  readonly model: FrozenTaskModel | null;
  readonly reportState: TaskReportState;
  readonly hasReadReport: boolean;
  readonly context: TaskConversationContext | null;
  readonly botName: string;
  readonly tab: InspectorTab | null;
  readonly onSelectTab: (tab: InspectorTab) => void;
  readonly i18n: I18nRuntime;
  readonly triggerRef: React.RefObject<HTMLElement | null>;
  readonly onClose: () => void;
  readonly onRetryReport: () => void;
  readonly onTaskConversation: (request: Omit<TaskConversationRequest, 'id'>) => void;
  readonly onSelectSession?: (sessionId: string) => void;
}

export const TaskEvidenceInspector = memo(function TaskEvidenceInspector({
  id,
  overlay,
  workspaceId,
  session,
  model,
  reportState,
  hasReadReport,
  context,
  botName,
  tab,
  onSelectTab,
  i18n,
  triggerRef,
  onClose,
  onRetryReport,
  onTaskConversation,
  onSelectSession,
}: TaskEvidenceInspectorProps) {
  const isZh = i18n.locale.startsWith('zh');
  const hasVerification = Boolean(
    session.verification && (
      verdictStrip(session.verification, isZh).tone || session.verification.reviewAttempts.length > 0
      || session.verification.checks.some(
        (check) => check.name === 'independent_verifier' && check.reason !== 'not_required',
      )
    ),
  );
  const panelRef = useRef<HTMLElement>(null);

  useInteractionLayer(tab !== null && overlay, {
    roots: [panelRef],
    trigger: triggerRef,
    modal: false,
    outside: true,
    onClose,
  });

  if (!tab) return null;

  const tabs: ReadonlyArray<readonly [InspectorTab, string]> = hasVerification
    ? [
        ['brief', isZh ? '说明' : 'Brief'],
        ['verdict', isZh ? '核验' : 'Verdict'],
        ['coordination', isZh ? '边界与信息' : 'Scope'],
      ]
    : [
        ['brief', isZh ? '说明' : 'Brief'],
        ['coordination', isZh ? '边界与信息' : 'Scope'],
      ];

  const activeTab: InspectorTab = tab === 'verdict' && !hasVerification ? 'brief' : tab;
  const ended = session.followUp ? session.followUp.owner === 'none' : ['accepted', 'cancelled'].includes(session.status);
  const needsYou = session.followUp ? session.followUp.owner === 'user' : ['waiting_user', 'result_ready'].includes(session.status);
  const question = needsYou ? context?.question : null;
  const messageId = context?.messageId || session.anchorMessageId || undefined;
  const updateText = context?.content.replace(/\s+/g, ' ').trim() ?? '';
  const updatePreview = updateText.length > 240 ? `${updateText.slice(0, 240)}…` : updateText;

  return (
    <aside
      id={id}
      ref={panelRef}
      className={`bot-task-inspector${overlay ? ' is-overlay' : ''}`}
      aria-label={isZh ? '任务详情' : 'Task details'}
    >
      <header className="bot-inspector-head">
        <span className="bot-inspector-title">
          {isZh ? '任务详情' : 'Task Details'}
        </span>
        <button
          type="button"
          className="bot-tray-close"
          aria-label={isZh ? '关闭详情抽屉' : 'Close task details'}
          onClick={onClose}
        >
          <PeerIcon name="close" size={14} />
        </button>
      </header>
      <div className="bot-inspector-tabs" role="tablist">
        {tabs.map(([key, label]) => (
          <button
            key={key}
            type="button"
            role="tab"
            aria-selected={activeTab === key}
            className={`bot-inspector-tab${activeTab === key ? ' is-active' : ''}`}
            onClick={() => onSelectTab(key)}
          >
            {label}
          </button>
        ))}
      </div>
      <div className="bot-inspector-body">
              {session.evidenceRefs.length > 0 ? (
                <section className="bot-inspector-section">
                  <h3>{isZh ? '结果与证据' : 'Results and evidence'}</h3>
                  <EvidencePreview refs={session.evidenceRefs} i18n={i18n} inline workspaceId={workspaceId}
                    task={session.planId ? { sessionId: session.sessionId, planId: session.planId } : undefined} />
                </section>
              ) : null}
        {activeTab === 'brief' ? (
          <div className="bot-inspector-brief">
            {reportState !== 'ready' ? <div className="bot-task-report-read" aria-busy={reportState === 'loading'}>
              <p role="status">{i18n.t(reportState === 'loading' ? 'projectAgent.drawer.task.readingReport'
                : hasReadReport ? 'projectAgent.drawer.task.reportStale' : 'projectAgent.drawer.task.reportUnavailable')}</p>
              {reportState === 'unavailable' ? <button type="button" className="bot-task-btn" onClick={onRetryReport}>
                {i18n.t('projectAgent.background.retry')}
              </button> : null}
            </div> : null}
            <section className="bot-inspector-section">
              <h3>{i18n.t(question ? 'projectAgent.drawer.task.question' : ended
                ? 'projectAgent.drawer.task.followUpEnded' : 'projectAgent.drawer.task.followUp', { name: botName })}</h3>
              {question ? <p className="bot-task-question">{question.content}</p>
                : <p className="bot-task-hint">{i18n.t(ended ? 'projectAgent.drawer.task.endedQuestion' : 'projectAgent.drawer.task.noQuestion', { name: botName })}</p>}
              <button type="button" className="bot-task-btn" onClick={() => onTaskConversation(question
                ? { messageId, cardId: question.cardId }
                : { messageId, taskTitle: session.title, draft: i18n.t(ended ? 'projectAgent.drawer.task.askEndedDraft'
                    : 'projectAgent.drawer.task.askDraft', { title: session.title }) })}>
                {i18n.t(question ? 'projectAgent.drawer.task.answer' : ended ? 'projectAgent.drawer.task.askEnded'
                  : 'projectAgent.drawer.task.ask', { name: botName })}
              </button>
              {!question && <p className="bot-task-action-note">{i18n.t('projectAgent.drawer.task.draftHint')}</p>}
            </section>
            {!question && updatePreview && <section className="bot-inspector-section">
              <p className="bot-task-update-preview">{updatePreview}</p>
              <button type="button" className="bot-task-btn" onClick={() => onTaskConversation({ messageId })}>
                {i18n.t('projectAgent.drawer.task.viewUpdate')}
              </button>
            </section>}
            {session.failure ? (
              <section className="bot-inspector-section">
                <h3>{isZh ? '中止原因' : 'Failure detail'}</h3>
                {session.failure.message && session.failure.message !== session.failure.code && <p className="bot-inspector-brief-text">{session.failure.message}</p>}
                <details><summary><PeerIcon name="chevronRight" size={13} />{isZh ? '诊断信息' : 'Diagnostics'}</summary>
                  <code className="bot-inspector-code">{session.failure.code}</code>
                  <CopyButton text={session.failure.code} zh={isZh} />
                </details>
              </section>
            ) : null}
            {session.summary ? (
              <section className="bot-inspector-section">
                <h3>{isZh ? '委派说明' : 'Delegated brief'}</h3>
                <p className="bot-inspector-brief-text">{session.summary}</p>
              </section>
            ) : (
              <p className="bot-inspector-empty">
                {isZh ? '暂无额外任务说明。' : 'No task brief recorded.'}
              </p>
            )}
            {session.workerOutput && session.workerOutput !== session.summary ? (
              <section className="bot-inspector-section">
                <h3>{isZh ? '执行汇报摘要' : 'Execution summary'}</h3>
                <p className="bot-inspector-brief-text">{session.workerOutput}</p>
              </section>
            ) : null}
          </div>
        ) : activeTab === 'verdict' ? (
          session.verification ? (
            <TaskVerification detail={session.verification} i18n={i18n} workspaceId={workspaceId}
              task={session.planId ? { sessionId: session.sessionId, planId: session.planId } : undefined} matterId={session.matterId ?? undefined} />
          ) : (
            <p className="bot-inspector-empty">
              {isZh ? '还没有独立检查的结论。' : 'No independent verification verdict yet.'}
            </p>
          )
        ) : (
          <div className="bot-inspector-scope">
            <CoordinationDetails
              session={session}
              i18n={i18n}
              workspaceId={workspaceId}
              onSelect={onSelectSession}
            />
            <dl className="bot-inspector-meta">
              <TaskBranchLineageDetails binding={session.deliveryBinding} i18n={i18n} />
              <div>
                <dt>{i18n.t('projectAgent.drawer.task.id')}</dt>
                <dd><code>{session.sessionId}</code></dd>
              </div>
              {model ? (
                <div>
                  <dt>{i18n.t('projectAgent.drawer.frozenModel')}</dt>
                  <dd title={model.title}>{model.name}{model.effort ? ` · ${model.effort}` : null}</dd>
                </div>
              ) : null}
              {session.anchorMessageId ? (
                <div>
                  <dt>{i18n.t('projectAgent.drawer.anchor')}</dt>
                  <dd><code>{session.anchorMessageId}</code></dd>
                </div>
              ) : null}
            </dl>
          </div>
        )}
      </div>
    </aside>
  );
});
