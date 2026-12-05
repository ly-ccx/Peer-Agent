import { ConversationSceneDrawer } from './ConversationScene';
export { ConversationSceneDrawer } from './ConversationScene';
import { MotionDetails } from '../../app/components/MotionDetails';
import type { I18nRuntime } from '@peer-agent/i18n';
import { WORK_SESSION_STATUSES } from '@peer-agent/protocol';
import { useId, useState } from 'react';
import { TaskConversationButton } from './TaskConversationButton';
import { formatDrawerSessionStatus, formatDrawerStamp, isActivelyVerifying, isAwaitingBotReport, isTaskStatusSpinning, isVerificationFailed, type DrawerSession } from '../state/drawerState';
import { PeerIcon } from '../../ui/icons';
import type { TaskConversationContext, TaskConversationRequest } from '../state/taskConversationState';
import { taskProgressPreview, type TaskReportState } from '../state/taskDetailState';
import { TaskCancelButton } from '../state/TaskCancellation';
import { CoordinationDecision } from '../coordination/CoordinationDecision';
import { workPanelNeedsUser } from '../state/botWorkPanelState';
import { CoordinationDetails } from './CoordinationDetails';
import { EvidencePreview } from './EvidencePreview';
import { TaskVerification } from './TaskVerification';
import '../styles/bot-task-detail.css';

export function SessionDetail({
  workspaceId,
  workspacePath,
  session,
  i18n,
  isZh,
  onBack,
  onConversation,
  botName,
  context,
  reportState,
  hasReadReport,
  onRetryReport,
  onRefreshSessions,
  onSelect,
  embedded = false,
}: {
  readonly embedded?: boolean;
  readonly workspaceId: string;
  readonly workspacePath: string;
  readonly session: DrawerSession;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly onBack: () => void;
  readonly onConversation: (request: Omit<TaskConversationRequest, 'id'>) => void;
  readonly botName: string;
  readonly context: TaskConversationContext | null;
  readonly reportState: TaskReportState;
  readonly hasReadReport: boolean;
  readonly onRetryReport: () => void;
  readonly onRefreshSessions?: () => Promise<void>;
  readonly onSelect?: (sessionId:string)=>void;
}) {
  const [sceneOpen, setSceneOpen] = useState(false);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const detailsId = useId();
  const status = WORK_SESSION_STATUSES.find(value => value === session.status);
  const followUp = session.followUp;
  const needsYou = workPanelNeedsUser(session);
  const label = formatDrawerSessionStatus(session, i18n,
    status === 'waiting_user' ? i18n.t('projectAgent.chat.work.waiting')
      : status === 'result_ready' && needsYou ? i18n.t('projectAgent.chat.work.resultReady')
        : status ? i18n.t(`projectAgent.chat.sessionState.${status}`) : i18n.t('projectAgent.chat.work.unavailable'));
  const verifying = isActivelyVerifying(session);
  const verifyFailed = isVerificationFailed(session);
  const spinning = session.coordination?.phase !== 'stopping' && !needsYou && isTaskStatusSpinning(session);
  const statusIcon = spinning ? 'loader' : verifyFailed ? 'warning' : isAwaitingBotReport(session) ? 'circle' : null;
  const progress = taskProgressPreview(session, context, i18n);
  const stamp = formatDrawerStamp(session.spawnedAt);
  const hint = needsYou ? 'confirm'
    : session.status === 'failed' || session.status === 'unavailable' || verifyFailed ? 'failed'
    : session.status === 'accepted' || session.status === 'cancelled' ? 'ended' : 'working';
  const question = needsYou && !session.coordinationDecision ? context?.question : null;
  const ended = followUp ? followUp.owner === 'none' : session.status === 'accepted' || session.status === 'cancelled';
  const title = session.title && session.title !== session.sessionId ? session.title : i18n.t('projectAgent.chat.work.related');
  const messageId = context?.messageId || session.anchorMessageId || undefined;
  const updateText = context?.content.replace(/\s+/g, ' ').trim() ?? '';
  const updatePreview = updateText.length > 240 ? `${updateText.slice(0, 240)}…` : updateText;
  return (
    <>
    <div className="bot-drawer-detail bot-task-detail" data-status={session.status} hidden={embedded && sceneOpen} inert={embedded && sceneOpen}>
      <button type="button" className="bot-task-back" onClick={onBack}><PeerIcon name="back" size={14} />{i18n.t('projectAgent.drawer.back')}</button>
      <header className="bot-task-detail-head">
        <h2>{title}</h2>
        <div className="bot-task-detail-meta"><span className="bot-task-status">
          {statusIcon && <PeerIcon name={statusIcon} size={12} className={spinning ? 'motion-spin' : undefined} />}
          {label}
        </span></div>
      </header>
      <section className="bot-task-progress" aria-label={i18n.t('projectAgent.drawer.progress')}>
        <p className="bot-task-progress-text">{progress && progress !== session.status ? progress : label}</p>
      </section>
      <CoordinationDecision workspaceId={workspaceId} i18n={i18n} available={session.status !== 'unavailable'}
        card={session.coordinationDecision} blockedReason={session.blockedReason}
        refresh={() => { void onRefreshSessions?.(); onRetryReport(); }} />
      <div className="bot-task-actions">
        <button type="button" className="ui-button bot-task-full-toggle" aria-expanded={detailsOpen} aria-controls={detailsId}
          onClick={() => setDetailsOpen(open => !open)}>
          {i18n.t(detailsOpen ? 'projectAgent.drawer.task.closeFull' : 'projectAgent.drawer.task.openFull')}
          <PeerIcon name="chevronDown" size={14} />
        </button>
        <TaskConversationButton className="ui-button is-primary bot-task-scene" workspaceId={workspaceId} workspacePath={workspacePath}
          session={session} title={title} i18n={i18n} onOpenFallback={() => setSceneOpen(true)} onOpenBot={() => onConversation({})} />
      </div>
      <section className="bot-task-full" id={detailsId} hidden={!detailsOpen} aria-label={i18n.t('projectAgent.drawer.task.openFull')}>
        <div className="bot-task-full-content">
          {stamp && <time className="bot-task-created" dateTime={session.spawnedAt}>{i18n.t('projectAgent.drawer.task.created', { time: stamp })}</time>}
          <p className="bot-task-hint">{i18n.t(`projectAgent.drawer.task.hint.${hint}`, { name: botName })}</p>
          <TaskCancelButton task={{ ...session, title }} i18n={i18n} />
          {reportState === 'ready' && !verifying && !['queued', 'starting', 'running', 'awaiting_approval'].includes(session.status) && session.verification
            && <TaskVerification detail={session.verification} i18n={i18n} workspaceId={workspaceId}
              task={session.planId ? { sessionId: session.sessionId, planId: session.planId } : undefined} matterId={session.matterId ?? undefined} />}
          <section className="bot-task-next">
            <h3>{i18n.t(question ? 'projectAgent.drawer.task.question' : ended ? 'projectAgent.drawer.task.followUpEnded' : 'projectAgent.drawer.task.followUp', { name: botName })}</h3>
            {question ? <p className="bot-task-question">{question.content}</p>
              : <p className="bot-task-hint">{i18n.t(ended ? 'projectAgent.drawer.task.endedQuestion' : 'projectAgent.drawer.task.noQuestion', { name: botName })}</p>}
            <button type="button" className="bot-task-conversation" onClick={() => onConversation(question
              ? { messageId, cardId: question.cardId }
              : { messageId, taskTitle: title, draft: i18n.t(ended ? 'projectAgent.drawer.task.askEndedDraft' : 'projectAgent.drawer.task.askDraft', { title }) })}>
              {i18n.t(question ? 'projectAgent.drawer.task.answer' : ended ? 'projectAgent.drawer.task.askEnded' : 'projectAgent.drawer.task.ask', { name: botName })}
              <PeerIcon name="arrowUpRight" size={13} />
            </button>
            {!question && <p className="bot-task-action-note">{i18n.t('projectAgent.drawer.task.draftHint')}</p>}
          </section>
          {!question && context?.content ? <section className="bot-task-update">
            <div className="bot-task-update-head"><h3>{i18n.t('projectAgent.drawer.task.update', { name: botName })}</h3>
              <time dateTime={context.createdAt}>{formatDrawerStamp(context.createdAt)}</time></div>
            <p className="bot-task-update-preview">{updatePreview}</p>
            <button type="button" className="bot-task-conversation" onClick={() => onConversation({ messageId: context.messageId })}>
              {i18n.t('projectAgent.drawer.task.viewUpdate')}<PeerIcon name="arrowUpRight" size={13} />
            </button>
          </section> : null}
          <MotionDetails className="bot-task-information" key={session.sessionId}>
            <summary><PeerIcon name="chevronRight" size={13} />{i18n.t('projectAgent.drawer.task.information')}</summary>
            <CoordinationDetails session={session} i18n={i18n} onSelect={onSelect} workspaceId={workspaceId} />
            <div className="bot-task-report-read" aria-busy={reportState === 'loading'}>
              {reportState !== 'ready' || !session.summary ? <p role="status">{i18n.t(reportState === 'loading'
                ? 'projectAgent.drawer.task.readingReport' : reportState === 'unavailable'
                  ? hasReadReport ? 'projectAgent.drawer.task.reportStale' : 'projectAgent.drawer.task.reportUnavailable'
                  : 'projectAgent.drawer.task.noReport')}</p> : null}
              {reportState === 'unavailable' && <button type="button" onClick={onRetryReport}>{i18n.t('projectAgent.background.retry')}</button>}
            </div>
            {session.summary && <section className="bot-task-instructions"><h3>{i18n.t('projectAgent.drawer.task.instructions')}</h3><p>{session.summary}</p></section>}
            <dl>
              {session.modelLabel && <div><dt>{i18n.t('projectAgent.drawer.frozenModel')}</dt><dd>{session.modelLabel}</dd></div>}
              <div><dt>{i18n.t('projectAgent.drawer.task.id')}</dt><dd><code>{session.sessionId}</code></dd></div>
              {session.anchorMessageId && <div><dt>{i18n.t('projectAgent.drawer.anchor')}</dt><dd><code>{session.anchorMessageId}</code></dd></div>}
              {session.evidenceRefs.length > 0 && <div><dt>{i18n.t('projectAgent.drawer.task.records', { count: session.evidenceRefs.length })}</dt>
                <dd><EvidencePreview refs={session.evidenceRefs} i18n={i18n} inline={embedded} workspaceId={workspaceId}
                  task={session.planId ? { sessionId: session.sessionId, planId: session.planId } : undefined} /></dd></div>}
            </dl>
          </MotionDetails>
        </div>
      </section>
    </div>
      {sceneOpen && session.conversationId ? (
        <ConversationSceneDrawer
          embedded={embedded}
          task={session.planId ? { sessionId: session.sessionId, planId: session.planId } : undefined}
          workspaceId={workspaceId}
          workspacePath={workspacePath}
          conversationId={session.conversationId}
          title={session.title}
          i18n={i18n}
          isZh={isZh}
          onClose={() => setSceneOpen(false)}
          onOpenBot={() => { setSceneOpen(false); onConversation({}); }}
        />
      ) : null}
    </>
  );
}
