import { HandoffCardView } from './HandoffCardView';
import { FrozenExecutorBadge } from '../ExecutorIcon';
import { ApprovalRuleLink, VaultApproval } from '../workspace/VaultApproval';
import { approvalCardReceipt, cardDecisionKey } from '../state/cardDecisionReceipt';
import { inputRecoveryFor } from '../state/useInputRecovery';
import type { GoalTask, InputDraftTaskRef } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { useContext, useRef, useState } from 'react';
import { clientApi } from '../../clientApi';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { PeerIcon } from '../../ui/icons';
import type { BotChatCard, BotChatCardAction } from '../state/botConversationState';
import { readBotCards } from '../state/botConversationState';
import { acpDenialCardDetail, protocolTimeoutDetail, agentFailureDetail, agentFailurePresentation, stoppedReplyMessage } from '../state/recoveryPresentation';
import { budgetFailureDetail } from '../state/replyRecoveryState';
import { cardActionErrorKey } from '../state/cardActionError';
import { CompletionReview } from './CompletionReview';
import { BotInputContext } from './BotInputContext';
import { useQuestionDismissal } from './useQuestionDismissal';
import { useCardPresence } from './useCardPresence';
import { isProjectCreationCapability } from '../state/globalConcierge';
import { DirectApprovalReview, ProjectCreationReview, projectCreationReview } from './DirectApprovalReview';
import { ApprovalCardFooter, allowOnceLabel, singleApprovalScope } from './ApprovalCardChrome';
import { approvalPresentation } from './approvalPresentation';
import { ApprovalReceipt } from './ApprovalReceipt';
import type { BotWorkIndex } from '../state/botWorkState';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { useTaskReport } from '../state/useTaskReport';

/**
 * 所有动作通过应用服务，由宿主校验状态与项目归属。
 */
export function CardView({
  actionsReady = true,
  creating,
  workspaceId,
  workspacePath,
  cards,
  i18n,
  workIndex,
  onOpenWork,
  onCiteToBot,
  previewPlan = false,
  onDone,
}: {
  readonly actionsReady?: boolean;
  readonly creating?: ReadonlySet<string>;
  readonly workspaceId: string;
  readonly workspacePath?: string;
  readonly cards: readonly BotChatCard[];
  readonly i18n: I18nRuntime;
  readonly workIndex?: BotWorkIndex;
  readonly onOpenWork?: (sessionId: string) => void;
  readonly onCiteToBot?: (ref: InputDraftTaskRef, prefillText?: string) => void;
  readonly previewPlan?: boolean;
  readonly onDone?: () => void;
}) {
  const presence = useCardPresence(cards);
  if (presence.visible.length === 0) return null;
  return (
    <div className="bot-cards">
      {presence.visible.map((card) => (
        <CardItem actionsReady={actionsReady} creating={creating?.has(card.cardId) ?? false} key={card.cardId} workspaceId={workspaceId} workspacePath={workspacePath} card={card} i18n={i18n}
          workIndex={workIndex} onOpenWork={onOpenWork} onCiteToBot={onCiteToBot} previewPlan={previewPlan} onDone={onDone} onClosed={() => presence.close(card.cardId)} />
      ))}
    </div>
  );
}

/** Provider diagnostics are preserved for inspection, separate from actionable cards. */
export function CardDiagnostics({ cards, i18n }: { readonly cards: readonly BotChatCard[]; readonly i18n: I18nRuntime }) {
  return <>{cards.filter(card => card.kind === 'agent_unavailable' && card.content
    && card.meta?.errorCode !== 'acp_permission_interrupted').map(card => (
    <section className="bot-trace-card bot-context-error" key={card.cardId}>
      <h3>{i18n.t('projectAgent.chat.context.error')}</h3>
      <pre>{protocolTimeoutDetail(card, i18n) ?? card.content}</pre>
    </section>
  ))}</>;
}

function CardItem({
  actionsReady,
  creating,
  workspaceId,
  workspacePath,
  card: sourceCard,
  i18n,
  workIndex,
  onOpenWork,
  onCiteToBot,
  previewPlan,
  onDone,
  onClosed,
}: {
  readonly actionsReady: boolean;
  readonly creating: boolean;
  readonly workspaceId: string;
  readonly workspacePath?: string;
  readonly card: BotChatCard;
  readonly i18n: I18nRuntime;
  readonly workIndex?: BotWorkIndex;
  readonly onOpenWork?: (sessionId: string) => void;
  readonly onCiteToBot?: (ref: InputDraftTaskRef, prefillText?: string) => void;
  readonly previewPlan: boolean;
  readonly onDone?: () => void;
  readonly onClosed: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [answer, setAnswer] = useState('');
  const [fullPlan, setFullPlan] = useState(false);
  const [receipt, setReceipt] = useState<{ key: string; source: BotChatCard; card: BotChatCard; once?: boolean } | null>(null);
  const [submitted, setSubmitted] = useState<string | null>(null);
  const [retired, setRetired] = useState<{ key: string; source: BotChatCard } | null>(null);
  const key = `${workspaceId}:${cardDecisionKey(sourceCard)}`;
  // A terminal host receipt remains valid for an identical challenge after a refresh.
  // Scope or challenge changes invalidate key; newer terminal source facts win.
  const sameApprovalReceipt = receipt?.card.kind === sourceCard.kind
    && ['approval', 'plan_approval'].includes(sourceCard.kind) && receipt.card.resolvedState === 'resolved';
  const card = sourceCard.resolvedState === 'resolved' ? sourceCard
    : receipt?.key === key && (receipt.source === sourceCard || sameApprovalReceipt) ? receipt.card : sourceCard;
  const waitingForFacts = submitted === key && card.resolvedState !== 'resolved';
  const sending = useRef(false);
  const submitInput = useContext(BotInputContext);
  const resolved = card.resolvedState === 'resolved' && card.handoff?.status !== 'published_branch';
  const failure = card.kind === 'agent_unavailable' ? agentFailurePresentation(card) : undefined;
  const timeout = failure && !failure.recovering && card.resolvedState !== 'resolved'
    && (!card.failureStatus || card.failureStatus.phase === 'current') ? protocolTimeoutDetail(card, i18n) : undefined;
  const failureTitle = failure ? timeout ?? i18n.t(failure.messageKey) : '';
  const acpDiagnostic = card.meta?.errorCode === 'acp_permission_interrupted' ? card.meta.diagnostic : undefined;
  const failureDetail = timeout ? null : failure?.detailKey
    ? acpDiagnostic ? acpDenialCardDetail(acpDiagnostic, i18n) : i18n.t(failure.detailKey)
    : failure && !failure.recovering ? agentFailureDetail(card, failureTitle) : null;
  const budgetDetail = failure && !failure.recovering ? budgetFailureDetail(card.recoveryAction) : null;
  const planApproval = card.kind === 'plan_approval';
  const projectCreation = card.kind === 'approval' && isProjectCreationCapability(card.refs?.capabilityId)
    && Boolean(card.refs?.turnId && card.refs?.toolCallId);
  const creationReview = projectCreation ? projectCreationReview(card.approvalReview) : null;
  const directApproval = projectCreation || card.kind === 'approval' && Boolean(card.refs?.turnId && card.refs.toolCallId);
  const workerApproval = card.kind === 'approval' && !directApproval && !!card.allowedDecisions;
  const reviewed = directApproval || workerApproval;
  const sessionId = card.refs?.sessionId;
  const listedSession = planApproval && sessionId ? workIndex?.byId.get(sessionId) : undefined;
  const planReport = useTaskReport(workspaceId, sessionId ?? null, previewPlan && planApproval && !resolved,
    listedSession?.status, true, listedSession?.sourceRevision);
  const session = planReport.detail ?? listedSession;
  const workingPlan = session?.workingPlan;
  const planId = previewPlan && session?.planId;
  const planRead = useResourceRead(planId ? JSON.stringify([workspaceId, sessionId, planId, session.sourceRevision]) : null,
    async () => {
      if (!planId) return null;
      const plan = await clientApi.goalPlansGet({ planId });
      return plan?.planId === planId && plan.conversationId === sessionId ? plan : null;
    }, Boolean(planId && !resolved));
  const plan = planRead.value;
  const zh = i18n.locale.startsWith('zh');
  const summary = planApproval ? card.content.trim() : '';
  const planTitle = plan?.title.trim() || session?.title.trim() || (summary !== 'goal.plan' && summary !== '计划待批准' ? summary : '');
  const planLabel = i18n.t('projectAgent.chat.planApprovalPending');
  const goal = plan?.goal || workingPlan?.summary || session?.summary;
  const steps = plan?.tasks?.map(task => ({ title: task.title }))
    ?? workingPlan?.steps ?? [];
  const scope = [...new Set([plan?.targetWorkspacePath ?? session?.deliveryBinding?.executionRoot,
    ...(plan?.boundaries?.inScope ?? [])].filter(Boolean))];
  const actions = card.actions?.filter(action => projectCreation ? ['allow', 'reject', 'cancel'].includes(action.id)
    : workerApproval ? (action.id === 'allow' && !!card.approvalReview && card.allowedDecisions?.includes('allow_once'))
      || (action.id === 'allow_task' && !!card.approvalReview && card.allowedDecisions?.includes('allow_task'))
      || (action.id === 'reject' && card.allowedDecisions?.includes('deny'))
    : action.id !== 'retry' || failure?.retryAllowed !== false);
  if (planApproval) actions?.sort((left, right) => Number(left.id === 'approve') - Number(right.id === 'approve'));
  const imageApproval = card.kind === 'approval' && (card.refs?.capabilityId === 'local.image.read' || actions?.some(a => a.payload?.capabilityId === 'local.image.read'));
  const imageState = card.resolution?.state;
  const imageNotice = card.refs?.decisionReason === 'permission_policy_changed' ? 'projectAgent.access.changed' : card.refs?.decisionReason === 'permission_timeout' ? 'projectAgent.chat.imageTimeout'
    : card.refs?.decisionReason === 'permission_unavailable' ? 'projectAgent.chat.imageUnavailable'
    : imageState === 'cancelled' ? 'projectAgent.chat.imageCancelled'
    : imageState === 'denied' ? 'projectAgent.chat.imageDenied'
    : imageState === 'approved' ? 'projectAgent.chat.imageApproved' : imageState === 'expired' ? 'projectAgent.chat.imageUnavailable' : 'projectAgent.chat.imageReadNotice';
  async function refreshFacts() {
    try {
      const directConversation = sourceCard.refs?.turnId && sourceCard.refs.toolCallId ? sourceCard.refs.conversationId : undefined;
      const latest = directConversation
        ? await clientApi.projectAgentListApprovals({ workspaceId, conversationId: directConversation, directTurn: true })
          .then(result => ({ ok: result.ok, cards: result.directCards }))
        : await clientApi.projectAgentReadConversation({ workspaceId, view: 'cards' });
      if (!latest.ok || !Array.isArray(latest.cards)) throw new Error('unavailable');
      const current = readBotCards(latest.cards).find(item =>
        item.cardId === sourceCard.cardId
        || Boolean(sourceCard.handoff && sourceCard.refs?.sessionId && item.handoff && item.refs?.sessionId === sourceCard.refs.sessionId),
      );
      if (current) setReceipt({ key, source: sourceCard, card: current });
      else setRetired({ key, source: sourceCard });
      onDone?.();
    } catch { setError(i18n.t('projectAgent.chat.cardsUnavailable')); }
  }
  const question = card.kind === 'question';
  const freeAnswer = question && !submitInput ? actions?.find(action =>
    action.id === 'answer' && action.channel === 'project-agent:submit-input' &&
    !(typeof action.payload?.text === 'string' && action.payload.text.trim())) : undefined;
  const decisionDisabled = !actionsReady || busy || waitingForFacts || resolved;
  const dismissal = useQuestionDismissal(question && resolved, onClosed, node =>
    node.closest('.bot-convo')?.querySelector<HTMLTextAreaElement>('.bot-composer textarea:not(:disabled)') ?? null);
  if (retired?.key === key && retired.source === sourceCard || question && !dismissal.present) return null;
  if (question && (card.handoff || /^card:question:(?!reply:|objective:)[^:]+:handoff/.test(card.cardId))) {
    if (resolved) return null;
    const handoffSession = sessionId ? workIndex?.byId.get(sessionId) : undefined;
    return <HandoffCardView key={key} workspaceId={workspaceId} card={card} i18n={i18n} disabled={decisionDisabled}
      onOpenWork={onOpenWork} onCiteToBot={onCiteToBot}
      taskBranch={handoffSession?.deliveryBinding?.taskBranch}
      taskStatus={handoffSession?.status}
      anchorMessageId={handoffSession?.anchorMessageId || undefined}
      refresh={refreshFacts} />;
  }
  if (!projectCreation && directApproval && sourceCard.allowedDecisions && sourceCard.policyRevision != null) {
    return <VaultApproval key={JSON.stringify([workspaceId,card.cardId,card.policyRevision,card.ruleScope])} card={card} workspaceId={workspaceId} workspacePath={workspacePath} ready={actionsReady} i18n={i18n} />;
  }
  if (!projectCreation && (card.kind === 'approval' || planApproval) && resolved) {
    const outcome = <ApprovalReceipt card={card} i18n={i18n} notice={imageApproval ? imageNotice : undefined}
      planTitle={planApproval ? planTitle : undefined} once={receipt?.key === key && receipt.once} />;
    return card.resolution?.state === 'approved' && card.refs?.approvalId && directApproval && card.refs.toolCallId
      ? <>{outcome}<ApprovalRuleLink workspaceId={workspaceId} approvalId={card.refs.approvalId} zh={i18n.locale.startsWith('zh')} /></>
      : outcome;
  }
  const decisionState = card.resolution?.state;
  const creationStatus = decisionState === 'approved' ? (creating ? 'creating' : 'approved')
    : decisionState === 'expired' || decisionState === 'cancelled' || decisionState === 'denied' ? decisionState
    : busy || waitingForFacts ? 'submitting' : 'awaiting';
  function submitAction(action: BotChatCardAction, text: string) {
    if (decisionDisabled || sending.current || (projectCreation && action.id === 'allow' && !creationReview)) return;
    if (question && action.channel === 'project-agent:submit-input') dismissal.captureFocus();
    sending.current = true;
    setBusy(true);
    setError('');
    const answerTo = typeof action.payload?.answerTo === 'string' ? action.payload.answerTo : undefined;
    const request = submitInput && action.channel === 'project-agent:submit-input'
      ? submitInput(text, answerTo)
      : runCardAction(workspaceId, { ...action, payload: { ...action.payload, text } }, projectCreation);
    void request.then(result => {
      const factualReceipt = approvalCardReceipt(workspaceId, sourceCard, result);
      if (factualReceipt) setReceipt({ key, source: sourceCard, card: factualReceipt,
        once: reviewed && action.id === 'allow' });
      if (!result?.ok) {
        setError(i18n.t(cardActionErrorKey(result?.code)));
        if (action !== freeAnswer) void refreshFacts();
        return;
      }
      if (!factualReceipt) { setSubmitted(key); void refreshFacts(); }
      else onDone?.();
    }).catch(() => setError(i18n.t('projectAgent.chat.actionFailed')))
      .finally(() => { sending.current = false; setBusy(false); });
  }

  if (reviewed && !projectCreation) {
    const capability = card.refs?.capabilityId ?? '';
    const task = sessionId ? workIndex?.byId.get(sessionId) : undefined;
    const review = approvalPresentation(capability, card.approvalReview ?? '', i18n, { worktreePath: task?.deliveryBinding?.worktreePath, workspacePath });
    const taskTitle = task?.title || (workerApproval && card.content !== capability ? card.content : '');
    const display = taskTitle ? { ...review, metadata: [...review.metadata, zh ? `任务：${taskTitle}` : `Task: ${taskTitle}`] } : review;
    const highRisk = review.tone === 'danger';
    // The list above is the host-supported set, including the deny-only recovery path.
    const ordered = [...(actions ?? [])].sort((left, right) => approvalActionOrder(left.id) - approvalActionOrder(right.id));
    const taskScope = ordered.some(action => action.id === 'allow_task');
    const scope = taskScope ? (zh ? '可在本任务内重复放行' : 'Can be allowed for this task')
      : ordered.some(action => action.id === 'allow') ? singleApprovalScope(zh, highRisk) : undefined;
    return <section className="bot-card approval-card" data-tone={review.tone} data-card-id={card.cardId}
      data-turn-id={directApproval ? card.refs?.turnId : undefined} aria-busy={busy}>
      <FrozenExecutorBadge identity={card.runtimeIdentity} />
      <DirectApprovalReview review={display} i18n={i18n}>
        {workerApproval && !card.approvalReview && <>
          <p>{i18n.t('projectAgent.direct.missingReview')}</p>
          {sessionId && onOpenWork && <button className="approval-card-disclosure" type="button" onClick={() => onOpenWork(sessionId)}>
            <PeerIcon name="arrowUpRight" size={12} />{i18n.t('projectAgent.chat.work.open')}
          </button>}
        </>}
        {waitingForFacts && <p role="status">{i18n.t('projectAgent.chat.decisionUpdating')} <button type="button" onClick={() => void refreshFacts()}>{i18n.t('projectAgent.history.retry')}</button></p>}
        {error && <p role="alert" className="bot-drawer-note">{error}</p>}
      </DirectApprovalReview>
      {ordered.length > 0 && <ApprovalCardFooter scope={scope}>
        {ordered.map((action, index) => <button key={`${action.id}-${index}`} type="button" data-action={action.id}
          data-variant={action.id === 'allow' ? 'primary' : action.id === 'reject' ? 'deny' : undefined}
          disabled={decisionDisabled}
          onClick={() => submitAction(action, typeof action.payload?.text === 'string' ? action.payload.text : '')}>
          {action.id === 'allow' ? allowOnceLabel(zh, highRisk) : actionLabel(action, i18n, card.cardId)}
        </button>)}
      </ApprovalCardFooter>}
    </section>;
  }

  const openWork = planApproval && sessionId && onOpenWork ? () => onOpenWork(sessionId) : undefined;
  const planHeading = planApproval ? <>
    <span className="bot-plan-approval-icon"><PeerIcon name="fileText" size={17} /></span>
    <span className="bot-plan-approval-copy">
      {planTitle ? <span className="bot-plan-approval-label">{planLabel}</span> : null}
      <strong className="bot-plan-approval-title">
        <span>{planTitle || planLabel}</span>{openWork && !previewPlan ? <PeerIcon name="chevronRight" size={13} /> : null}
      </strong>
    </span>
  </> : null;
  return (
    <section ref={dismissal.ref} aria-busy={busy} inert={question && resolved ? true : undefined} aria-hidden={question && resolved ? true : undefined}
      aria-label={planApproval ? [planLabel, planTitle].filter(Boolean).join(' · ') : undefined}
      className={`bot-card${card.kind === 'agent_stopped' ? ' bot-stopped-reply' : ''}${card.kind === 'agent_unavailable' ? ' bot-unavailable-reply' : ''}${question ? ' bot-question' : ''}${planApproval ? ' bot-plan-approval' : ''}${resolved ? ' is-resolved' : ''}${projectCreation ? ' bot-direct-approval bot-project-creation-approval' : ''}`} data-card-id={card.cardId} data-turn-id={directApproval ? card.refs?.turnId : undefined}>
      {(planApproval || card.kind === 'approval') && <FrozenExecutorBadge identity={card.runtimeIdentity} />}
      {planApproval ? (
        openWork && !previewPlan ? <button type="button" className="bot-plan-approval-heading bot-plan-approval-link" onClick={openWork}
          title={i18n.t('projectAgent.chat.work.open')}>{planHeading}</button>
          : <div className="bot-plan-approval-heading">{planHeading}</div>
      ) : projectCreation ? <ProjectCreationReview review={creationReview} status={creationStatus} workspaceId={workspaceId} i18n={i18n} />
        : card.completionReview ? <CompletionReview title={card.content} review={card.completionReview} i18n={i18n} /> : card.kind === 'agent_stopped' ? <>
        {card.content && !['已停止当前回复；可点击重试继续。', '已停止当前回复'].includes(card.content.trim())
          ? <div className="bot-reply-body"><MarkdownMessage content={card.content} /></div> : null}
        <p className="bot-live-status"><PeerIcon name="stop" size={13} />
          {i18n.t(stoppedReplyMessage(card, actionsReady && !busy && !waitingForFacts))}</p>
      </> : failure ? <><p className="bot-reply-body" role={failure.recovering ? 'status' : undefined}>{failureTitle}</p>
        {failureDetail ? <p className="bot-live-status">{failureDetail}</p> : null}
        {budgetDetail ? <p className="bot-live-status">{i18n.t(budgetDetail.key, budgetDetail.params)} {i18n.t(budgetDetail.sourceKey)}</p> : null}
        {card.failureStatus?.activeSessionIds.length ? <p className="bot-live-status">{i18n.t('projectAgent.chat.childWorkContinues', { count: card.failureStatus.activeSessionIds.length })}</p> : null}</>
        : card.kind === 'approval' && card.refs?.decisionReason === 'permission_policy_changed' ? <><p role="status">{i18n.t('projectAgent.access.changed')}</p><p>{card.content}</p></>
        : imageApproval ? <><p role="status">{i18n.t(imageNotice)}</p><p>{card.content}</p>{!resolved && card.refs?.deadlineAt ? <p className="bot-drawer-note">{i18n.t('projectAgent.chat.imageWaitLimit')}</p> : null}</>
        : <p>{card.kind === 'question' && card.cardId.startsWith('card:question:reply:') ? i18n.t('projectAgent.chat.chooseAnswer') : card.content}</p>}
      {previewPlan && planApproval ? <div className="bot-plan-approval-preview">
        {goal && goal !== planTitle ? <p>{goal}</p> : null}
        {fullPlan && plan?.tasks?.length ? <ReviewPlanSteps tasks={plan.tasks} /> :
          steps.length ? <ol>{(fullPlan ? steps : steps.slice(0, 3)).map((step, index) => <li key={index}>{step.title}</li>)}</ol> : null}
        {scope.length ? <p>{zh ? '改动范围' : 'Change scope'} · {(fullPlan ? scope : scope.slice(0, 3)).join(' · ')}</p> : null}
        {fullPlan && plan?.boundaries?.outOfScope?.length ? <p>{zh ? '范围之外' : 'Out of scope'} · {plan.boundaries.outOfScope.join(' · ')}</p> : null}
        {fullPlan && plan?.successCriteria?.length ? <>
          <strong>{zh ? '验收标准' : 'Success criteria'}</strong>
          <ol>{plan.successCriteria.map(criterion => <li key={criterion.id}>{criterion.description}</li>)}</ol>
        </> : null}
      </div> : null}
      {freeAnswer && !resolved ? <form className="bot-question-answer" onSubmit={event => {
        event.preventDefault();
        if (answer.trim()) submitAction(freeAnswer, answer);
      }}>
        <textarea aria-label={zh ? '你的回答' : 'Your answer'} placeholder={zh ? '输入你的回答…' : 'Write your answer…'}
          value={answer} rows={2} disabled={decisionDisabled} onChange={event => setAnswer(event.target.value)}
          onKeyDown={event => {
            if (event.key !== 'Enter' || !(event.metaKey || event.ctrlKey) || event.nativeEvent.isComposing) return;
            event.preventDefault();
            if (answer.trim()) submitAction(freeAnswer, answer);
          }} />
        <button className="ui-button is-compact is-primary" type="submit" disabled={decisionDisabled || !answer.trim()}>
          {zh ? '发送回答' : 'Send answer'}
        </button>
      </form> : null}
      {resolved || !actions?.some(action => action !== freeAnswer) ? null : (
        <div className={planApproval ? 'bot-card-actions bot-plan-approval-actions' : 'bot-card-actions'}>
          {previewPlan && (openWork || plan || workingPlan) ? <button type="button"
            aria-expanded={plan || workingPlan ? fullPlan : undefined}
            onClick={() => { if (plan || workingPlan) setFullPlan(value => !value); else openWork?.(); }}>
            {fullPlan ? (zh ? '收起完整计划' : 'Hide full plan') : (zh ? '查看完整计划' : 'View full plan')}
            <PeerIcon name={plan || workingPlan ? 'chevronDown' : 'arrowUpRight'} size={13} />
          </button> : null}
          {actions.filter(action => action !== freeAnswer).map((action, index) => (
            <button
              key={`${action.id}-${index}`}
              type="button"
              data-action={projectCreation ? action.id : undefined}
              data-primary={projectCreation ? i18n.t(action.id === 'allow' ? 'globalBot.create.approve' : action.id === 'reject'
                ? 'globalBot.create.deny' : 'globalBot.create.cancel') : planApproval && action.id === 'approve' ? 'true' : undefined}
              disabled={!actionsReady || busy || waitingForFacts || resolved || projectCreation && action.id === 'allow' && !creationReview}
              onClick={() => submitAction(action, typeof action.payload?.text === 'string' ? action.payload.text : '')}
            >
              {projectCreation ? i18n.t(action.id === 'allow' ? 'globalBot.create.approve' : action.id === 'reject'
                ? 'globalBot.create.deny' : 'globalBot.create.cancel') : planApproval && action.id === 'approve' ? i18n.t('projectAgent.chat.approvePlan') : actionLabel(action, i18n, card.cardId)}
            </button>
          ))}
        </div>
      )}
      {waitingForFacts && !projectCreation ? <p role="status">{i18n.t('projectAgent.chat.decisionUpdating')} <button type="button" onClick={() => void refreshFacts()}>{i18n.t('projectAgent.history.retry')}</button></p> : null}
      {!resolved && error ? <p role="alert" className="bot-drawer-note">{error}</p> : null}
    </section>
  );
}

function ReviewPlanSteps({ tasks }: { tasks: readonly GoalTask[] }) {
  return <ol>{tasks.map(task => <li key={task.taskId}>
    {task.title}
    {task.path?.length ? <ol>{task.path.map((step, index) => <li key={index}>{step}</li>)}</ol> : null}
    {task.subtasks?.length ? <ReviewPlanSteps tasks={task.subtasks} /> : null}
  </li>)}</ol>;
}

function approvalActionOrder(id: string) {
  return id === 'reject' ? 0 : id === 'allow' ? 2 : 1;
}

// These native answers are also routing values. Keep the submitted payload in its original language.
const nativeAnswerLabels: Readonly<Record<string, string>> = {
  '取消这个任务': 'Cancel task', '重新安排任务': 'Reschedule task',
  '开始': 'Start', '暂不': 'Not now',
};

function actionLabel(action: BotChatCardAction, i18n: I18nRuntime, cardId: string): string {
  const text = typeof action.payload?.text === 'string' ? action.payload.text.trim() : '';
  if (text && i18n.locale === 'en-US' && action.id === 'answer'
    && (cardId.startsWith('card:question:objective:') || /:dependency$/.test(cardId))) {
    return nativeAnswerLabels[text] ?? text;
  }
  if (text) return text;
  if (action.id === 'allow') return i18n.t('projectAgent.chat.allowOnce');
  if (action.id === 'allow_task') return i18n.t(action.payload?.capabilityId === 'local.image.read' ? 'projectAgent.chat.allowImage' : 'projectAgent.chat.allowTask');
  if (action.id === 'continue') return i18n.t('projectAgent.chat.approveContinue');
  if (action.id === 'approve') return i18n.t('projectAgent.chat.approve');
  if (action.id === 'cancel') return i18n.t('recovery.cancel');
  if (action.id === 'cancel_read') return i18n.t('projectAgent.chat.cancelImageRead');
  if (action.id === 'reject') return i18n.t('projectAgent.chat.reject');
  if (action.id === 'answer') return i18n.t('projectAgent.chat.answer');
  if (action.id === 'confirm') return i18n.t('projectAgent.chat.confirmResult');
  if (action.id === 'confirm_completion') return i18n.t('projectAgent.chat.confirmCompletion');
  if (action.id === 'retry_completion') return i18n.t('projectAgent.chat.retryCompletion');
  if (action.id === 'accept_readme') return i18n.t('projectAgent.chat.acceptReadme');
  if (action.id === 'retry') return i18n.t(cardId.startsWith('card:agent_stopped:') ? 'projectAgent.history.retry' : 'projectAgent.chat.continueRetry');
  return action.id;
}

async function runCardAction(workspaceId: string, action: BotChatCardAction, projectCreation: boolean): Promise<{ ok: boolean; code?: string }> {
  const payload = action.payload || {};
  if (action.channel === 'project-memory:restore' && typeof payload.id === 'string' && payload.resolveConflict === true) {
    return clientApi.projectMemoryRestore({ workspaceId, id: payload.id, resolveConflict: true });
  }
  if (action.channel === 'project-agent:decide-approval') {
    const approvalId = typeof payload.approvalId === 'string' ? payload.approvalId : '';
    const decision = projectCreation && payload.decision === 'reject' ? 'deny' : payload.decision;
    // Concierge decisions use the once-only Core contract. The shared card
    // projection supplies a legacy duration on denial and cancellation.
    const duration = projectCreation ? decision === 'approve' ? 'once' : undefined : payload.duration;
    if (!approvalId || (decision !== 'approve' && decision !== 'reject' && decision !== 'deny' && decision !== 'cancel')) return { ok: false, code: 'INVALID_INPUT' };
    return clientApi.projectAgentDecideApproval({ workspaceId, approvalId, decision,
      ...(duration === 'once' || duration === 'task' || duration === 'denied' ? { duration } : {}) });
  }
  if (action.channel === 'project-agent:submit-input') {
    const text = typeof payload.text === 'string' ? payload.text.trim() : '';
    const answerTo = typeof payload.answerTo === 'string' ? payload.answerTo : '';
    if (!text) return { ok: false, code: 'INVALID_INPUT' };
    return inputRecoveryFor(workspaceId).send({ text, answerTo, useDraft: false });
  }
  if (action.channel === 'project-agent:start-familiarize') return clientApi.projectAgentStartFamiliarize({ workspaceId });
  if (action.channel === 'project-agent:confirm-result' && typeof payload.sessionId === 'string') {
    if (payload.stage === 'manual_completion' && (typeof payload.reviewToken !== 'string' || !payload.reviewToken)) return { ok: false, code: 'INVALID_INPUT' };
    const confirmation = payload.stage === 'manual_completion' && typeof payload.reviewToken === 'string'
      ? { workspaceId, sessionId: payload.sessionId, stage: 'manual_completion', reviewToken: payload.reviewToken } as const
      : { workspaceId, sessionId: payload.sessionId };
    return clientApi.projectAgentConfirmResult(confirmation);
  }
  if (action.channel === 'project-agent:accept-readme') return clientApi.projectAgentAcceptReadme({ workspaceId });
  if (action.channel === 'project-agent:retry' && typeof payload.turnId === 'string') return clientApi.projectAgentRetry({ workspaceId, turnId: payload.turnId });
  return { ok: false, code: 'INVALID_ACTION' };
}
