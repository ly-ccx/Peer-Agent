import { useParentActivity } from './useParentActivity';
import { useTaskFollowUpDraft } from './taskFollowUpDraft';
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEventHandler } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotProfile, InputDraftTaskRef, MatterRun, ModelRoutingMenuOption } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import type { ChatTranscriptContext } from '../../chat/state/types';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { BotAccessControl } from '../BotAccessControl';
import { deterministicGateBlockedCode, hasCompletedReport, readDrawerSession, formatDrawerSessionStatus, isActivelyVerifying, isAwaitingBotReport, isTaskStatusSpinning, isVerificationFailed, type DrawerSession } from '../state/drawerState';
import type { TaskReportRead } from '../state/taskDetailState';
import { useTaskCancellation } from '../state/TaskCancellation';
import { taskCancellationFocus } from '../state/taskCancellationFocus';
import { canCancelTask } from '../state/botWorkState';
import type { TaskConversationContext, TaskConversationRequest } from '../state/taskConversationState';
import { ComposerTouchBar } from '../conversation/ComposerTouchBar';
import { ConversationSceneDrawer } from '../drawer/ConversationScene';
import { CoordinationDecision } from '../coordination/CoordinationDecision';
import { createMatterOperationIds } from '../matter/matterState';
import { TaskBranchLineage } from './TaskBranchLineage';
import { TaskEvidenceInspector, type InspectorTab } from './TaskEvidenceInspector';
import { Finalization, WorkerProgress } from '../matter/Finalization';
import { TaskWorkingPlanStrip } from './TaskWorkingPlanStrip';
import { frozenTaskModel, type FrozenTaskModel } from './frozenTaskModel';
import { taskFailure } from './taskFailureReason';
import '../styles/bot-task-workspace.css';
import '../styles/bot-touchbar.css';

interface PendingTaskApproval {
  readonly approvalId: string;
  readonly summary?: string;
  readonly capabilityId?: string;
  readonly sessionId?: string;
  readonly planId?: string;
  readonly state?: string;
}

export interface TaskWorkspaceViewProps {
  readonly matterRun?: MatterRun;
  readonly onReply?: (id: string) => void;
  readonly onRefreshMatter?: () => void;
  readonly matterId?: string;
  readonly workspaceId: string;
  readonly workspacePath: string;
  readonly profile: BotProfile;
  readonly sessionId: string;
  readonly session: DrawerSession | null;
  readonly title: string;
  readonly titleId: string;
  readonly taskReport: TaskReportRead;
  readonly models: readonly ModelRoutingMenuOption[];
  readonly context: TaskConversationContext | null;
  readonly inspectorId: string;
  readonly inspectorTab: InspectorTab | null;
  readonly inspectorTriggerRef: React.RefObject<HTMLElement | null>;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly onOpenInspectorTab: (tab: InspectorTab) => void;
  readonly onCloseInspector: () => void;
  readonly onBackToBot: (focusMessageId?: string) => void;
  readonly onTaskConversation: (request: Omit<TaskConversationRequest, 'id'>) => void;
  readonly onOpenTask: (sessionId: string) => void;
  readonly onCiteToBot: (ref: InputDraftTaskRef, prefillText?: string) => void;
  readonly onRefreshSessions: () => Promise<void>;
}

const INSPECTOR_PUSH_MIN = 960;

interface TaskFollowUpFeedback {
  readonly text: string;
  readonly error?: boolean;
}

/** Leaf composer owning followUpText so per-keystroke updates never re-render TaskWorkspaceView or ChatSurface. */
const TaskFollowUpComposer = memo(function TaskFollowUpComposer({
  workspaceId,
  matterId,
  sessionId,
  title,
  botDisplayName,
  answerTo,
  epoch,
  model,
  i18n,
  isZh,
  onFeedback,
  onCancel,
  cancelBusy,
}: {
  readonly workspaceId: string;
  readonly matterId?: string;
  readonly sessionId: string;
  readonly title: string;
  readonly botDisplayName: string;
  readonly answerTo?: string;
  readonly epoch: number;
  readonly model: FrozenTaskModel | null;
  readonly i18n: I18nRuntime;
  readonly isZh: boolean;
  readonly onFeedback: (feedback: TaskFollowUpFeedback | null) => void;
  readonly onCancel?: MouseEventHandler<HTMLButtonElement>;
  readonly cancelBusy?: boolean;
}) {
  const operation = useRef(createMatterOperationIds());
  const draft = useTaskFollowUpDraft(JSON.stringify([workspaceId, matterId, sessionId, epoch]));
  const followUpText = draft.text;
  const [sendingFollowUp, setSendingFollowUp] = useState(false);
  const [permissionSaving, setPermissionSaving] = useState(false);
  const composition = useCompositionGuard();

  const handleSendFollowUp = useCallback(async () => {
    const trimmed = followUpText.trim();
    if (!trimmed || sendingFollowUp) return;
    setSendingFollowUp(true);
    onFeedback(null);
    try {
      const result = await clientApi.projectAgentSubmitInput({
        workspaceId,
        ...(matterId ? { matterId } : {}),
        inputId: matterId ? operation.current.for({ matterId, sessionId, answerTo, text: trimmed }) : crypto.randomUUID(),
        text: trimmed,
        surface: 'desktop',
        taskRefs: [sessionId],
        ...(answerTo ? { answerTo } : {}),
      });
      if (!result?.ok) {
        onFeedback({
          text: isZh ? `发送失败（${result?.code || 'FAILED'}），原输入已保留。` : `Failed to send (${result?.code || 'FAILED'}).`,
          error: true,
        });
      } else {
        operation.current.clear();
        draft.clearSubmitted(followUpText);
        onFeedback({
          text: isZh ? `已发送给 ${botDisplayName}` : `Sent to ${botDisplayName}`,
        });
      }
    } catch {
      onFeedback({ text: isZh ? '发送状态待确认。草稿已保留。' : 'Delivery is unconfirmed. Your draft was kept.', error: true });
    } finally {
      setSendingFollowUp(false);
    }
  }, [draft, matterId, followUpText, sendingFollowUp, answerTo, workspaceId, sessionId, isZh, botDisplayName, onFeedback]);

  return (
    <form
      className="bot-task-followup-form"
      onSubmit={(event) => {
        event.preventDefault();
        void handleSendFollowUp();
      }}
    >
      <textarea
        rows={1}
        value={followUpText}
        disabled={sendingFollowUp}
        placeholder={isZh ? `围绕「${title}」追问或补充说明…` : `Ask a follow-up about "${title}"…`}
        aria-label={isZh ? '围绕当前任务追问' : 'Task follow-up'}
        onChange={(e) => draft.edit(e.target.value)}
        onCompositionStart={(e) => composition.start(e.currentTarget)}
        onCompositionEnd={(e) => composition.end(e.currentTarget)}
        onKeyUp={(e) => composition.keyUp(e.nativeEvent)}
        onBlur={() => composition.reset()}
        onKeyDown={(e) => {
          if (composition.keyDown(e.nativeEvent)) return;
          if (e.key === 'Enter' && !e.shiftKey) {
            e.preventDefault();
            void handleSendFollowUp();
          }
        }}
      />
      <div className="bot-task-followup-foot bot-composer-bar">
        <div className="bot-task-followup-leading">
          <BotAccessControl workspaceId={workspaceId} i18n={i18n} onSavingChange={setPermissionSaving} />
          {model ? (
            <span className="bot-task-frozen-model" role="group" title={model.title} aria-label={model.title}>
              <PeerIcon name="agentSpark" size={13} />
              <span className="bot-task-frozen-model-name">{model.name}</span>
              {model.effort ? <span className="bot-task-frozen-model-effort"> · {model.effort}</span> : null}
            </span>
          ) : null}
          <span className="bot-task-followup-hint">
            {isZh ? `围绕当前任务发送给 ${botDisplayName}` : `Sends to ${botDisplayName} with task context`}
          </span>
        </div>
        <div className="bot-task-followup-actions">
          {onCancel ? (
            <button type="button" className="bot-task-send-btn bot-task-stop-btn"
              disabled={cancelBusy} onClick={onCancel}
              aria-label={i18n.t(cancelBusy ? 'projectAgent.task.stopping' : 'chat.thread.stop')}
              title={i18n.t(cancelBusy ? 'projectAgent.task.stopping' : 'chat.thread.stop')}>
              <PeerIcon name="stop" size={14} />
            </button>
          ) : null}
          <button
            type="submit"
            className="bot-task-send-btn"
            disabled={sendingFollowUp || permissionSaving || !followUpText.trim()}
            aria-label={i18n.t('projectAgent.chat.send')}
            title={i18n.t('projectAgent.chat.send')}
          >
            <PeerIcon name="send" size={16} />
          </button>
        </div>
      </div>
    </form>
  );
});

export function TaskWorkspaceView(props: TaskWorkspaceViewProps) {
  const key = JSON.stringify([props.workspaceId, props.matterId, props.sessionId, props.session?.followUpEpoch]);
  return <TaskWorkspace key={key} {...props} />;
}

function TaskWorkspace({
  matterRun,
  onRefreshMatter, onReply,
  matterId,
  workspaceId,
  workspacePath,
  profile,
  sessionId,
  session,
  title,
  titleId,
  taskReport,
  models,
  context,
  inspectorId,
  inspectorTab,
  inspectorTriggerRef,
  i18n,
  isZh,
  onOpenInspectorTab,
  onCloseInspector,
  onBackToBot,
  onTaskConversation,
  onOpenTask,
  onCiteToBot,
  onRefreshSessions,
}: TaskWorkspaceViewProps) {
  const rootRef = useRef<HTMLDivElement>(null);
  const [overlayInspector, setOverlayInspector] = useState(false);
  const [pendingApproval, setPendingApproval] = useState<PendingTaskApproval | null>(null);
  const [approvalUnreadable, setApprovalUnreadable] = useState(false);
  const [verifyUnknown, setVerifyUnknown] = useState(false);
  const readVersion = useRef(0);
  const [approvalBusy, setApprovalBusy] = useState(false);
  const [verifyBusy, setVerifyBusy] = useState(false);
  const [feedback, setFeedback] = useState<TaskFollowUpFeedback | null>(null);
  const [liveTick, setLiveTick] = useState(0);
  const cancellation = useTaskCancellation();

  const isLiveSession = Boolean(session?.conversationId && session.status === 'running');
  const parentId = session?.blockedReason === 'waiting_parent_agent' ? matterId ?? profile.agentConversationId : null;
  const parentActive = useParentActivity(workspaceId, parentId);

  useEffect(() => {
    setLiveTick(0);
    if (!isLiveSession) return;
    const timer = window.setInterval(() => {
      setLiveTick((tick) => tick + 1);
    }, 1800);
    return () => window.clearInterval(timer);
  }, [isLiveSession, session?.conversationId]);

  useLayoutEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const measure = () => setOverlayInspector(el.clientWidth < INSPECTOR_PUSH_MIN);
    measure();
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null;
    ro?.observe(el);
    window.addEventListener('resize', measure);
    return () => {
      ro?.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, []);

  useEffect(() => {
    setFeedback(null);
    setVerifyBusy(false);
    setApprovalBusy(false);
  }, [sessionId]);

  const loadApprovals = useCallback(async () => {
    const version = ++readVersion.current;
    try {
      const res = await clientApi.projectAgentListApprovals({ workspaceId });
      if (version !== readVersion.current) return;
      if (!res?.ok || !Array.isArray(res.approvals)) {
        setApprovalUnreadable(true);
        return;
      }
      const match = (res.approvals as PendingTaskApproval[]).find((item) => {
        if (item.state && item.state !== 'open') return false;
        if (item.sessionId) return item.sessionId === sessionId;
        if (session?.planId && item.planId && item.planId === session.planId) return true;
        return false;
      });
      setApprovalUnreadable(false);
      setPendingApproval(match ?? null);
    } catch {
      if (version === readVersion.current) setApprovalUnreadable(true);
    }
  }, [workspaceId, sessionId, session?.planId]);

  useEffect(() => {
    void loadApprovals();
    return clientApi.onProjectAgentChanged((event) => {
      if (!event.workspaceIds?.length || event.workspaceIds.includes(workspaceId)) {
        void loadApprovals();
      }
    });
  }, [loadApprovals, workspaceId]);

  const handleApprovalDecision = useCallback(async (decision: 'approve' | 'reject') => {
    if (!pendingApproval || approvalBusy) return;
    setApprovalBusy(true);
    setFeedback(null);
    try {
      const result = await clientApi.projectAgentDecideApproval({
        workspaceId,
        approvalId: pendingApproval.approvalId,
        decision,
      });
      if (!result?.ok) {
        setFeedback({
          text: isZh ? `提交决定失败（${result?.code || 'FAILED'}）` : `Decision failed (${result?.code || 'FAILED'})`,
          error: true,
        });
      } else {
        setFeedback({
          text: decision === 'approve'
            ? (isZh ? '计划已批准，执行端已收到。' : 'Plan approved and synced with host.')
            : (isZh ? '计划已拒绝。任务没有启动，决定已记录。' : 'Plan rejected; receipt recorded.'),
        });
        await Promise.all([onRefreshSessions(), loadApprovals()]);
        taskReport.refresh();
      }
    } catch {
      readVersion.current++;
      setApprovalUnreadable(true);
    } finally {
      setApprovalBusy(false);
    }
  }, [pendingApproval, approvalBusy, workspaceId, isZh, onRefreshSessions, loadApprovals, taskReport]);

  const refreshCoordination = () => {
    void onRefreshSessions();
    taskReport.refresh();
  };

  const handleReverify = useCallback(async () => {
    if (verifyBusy) return;
    setVerifyBusy(true);
    setFeedback(null);
    try {
      const res = await clientApi.projectAgentVerifySession({ workspaceId, sessionId });
      if (!res?.ok) {
        const msg = res?.code === 'reverify_limit_exceeded'
          ? (isZh ? '已达到单会话独立核验上限（3/3 次），请在对话中指示下一步。' : 'Verification limit (3/3) reached.')
          : (isZh ? `未能发起独立重验（${res?.code || 'FAILED'}）` : `Re-verification failed (${res?.code || 'FAILED'})`);
        setFeedback({ text: msg, error: true });
      } else {
        setFeedback({
          text: isZh ? '已完成本轮独立只读核验，结果已更新。' : 'Independent verification complete.',
        });
        await onRefreshSessions();
        taskReport.refresh();
      }
    } catch {
      setVerifyUnknown(true);
    } finally {
      setVerifyBusy(false);
    }
  }, [verifyBusy, workspaceId, sessionId, isZh, onRefreshSessions, taskReport]);

  const originMessageId = context?.messageId || session?.anchorMessageId || undefined;
  const sceneTask = useMemo(
    () => (session?.planId ? { sessionId: session.sessionId, planId: session.planId } : undefined),
    [session?.sessionId, session?.planId],
  );
  const model = useMemo(
    () => (session ? frozenTaskModel(session, models, i18n) : null),
    [session, models, i18n],
  );
  const workerModelLabel = model?.name
    || (matterRun?.model && matterRun.model.trim().toLowerCase() !== 'default'
      ? matterRun.model.trim()
      : undefined);
  const transcriptContext = useMemo<ChatTranscriptContext>(() => ({
    kind: 'subtask',
    leadBotName: profile.displayName,
    workerLabel: workerModelLabel
      ? i18n.t('projectAgent.task.subagentWithModel', { model: workerModelLabel })
      : i18n.t('projectAgent.task.subagent'),
    taskTitle: title,
  }), [profile.displayName, workerModelLabel, i18n, title]);
  const handleBackFromScene = useCallback(
    () => onBackToBot(originMessageId),
    [onBackToBot, originMessageId],
  );

  if (!session) {
    return (
      <div className="bot-task-workspace" role="region" aria-labelledby={titleId} ref={rootRef}>
        <div className="bot-task-stage">
          <div className="bot-task-empty-stage">
            <p className="bot-inspector-empty">
              {taskReport.state === 'loading'
                ? (isZh ? '正在读取子任务会话…' : 'Loading task session…')
                : (isZh ? '暂时无法读取该子任务。' : 'Task details are unavailable.')}
            </p>
            {taskReport.state === 'unavailable' ? (
              <button type="button" className="bot-task-btn" onClick={taskReport.refresh}>
                {i18n.t('projectAgent.background.retry')}
              </button>
            ) : null}
          </div>
        </div>
      </div>
    );
  }

  const verificationV2 = matterRun?.verificationV2 ?? session.verificationV2;
  const blockedCode = session.presentation ? undefined : deterministicGateBlockedCode(verificationV2, matterRun?.git);
  const reportCompleted = !session.presentation && isAwaitingBotReport(session) && hasCompletedReport(session, matterRun) && !blockedCode;
  const statusLabel = session.presentation
    ? session.presentation.badgeLabel[isZh ? 'zh' : 'en']
    : reportCompleted
      ? i18n.t('projectAgent.chat.work.reported')
      : formatDrawerSessionStatus(session, i18n, undefined, parentActive, verificationV2, matterRun?.git);
  const followUp = session.followUp;
  const ended = session.presentation
    ? ['done', 'failed', 'cancelled'].includes(session.presentation.phase)
    : reportCompleted || (followUp ? !followUp.inCurrentList : ['accepted', 'cancelled', 'superseded', 'paused'].includes(session.status));
  const tone = session.presentation
    ? (session.presentation.tone === 'active' ? 'azure' : session.presentation.tone === 'neutral' ? 'muted' : session.presentation.tone)
    : pendingApproval || followUp?.owner === 'user' || (Boolean(blockedCode) && blockedCode !== 'invalid_report')
      ? 'warn'
      : isVerificationFailed(session) || session.status === 'failed'
        ? 'danger'
        : ended
          ? (reportCompleted || session.status === 'accepted' ? 'good' : 'muted')
          : 'azure';
  const verifying = isActivelyVerifying(session);
  const spinning = !ended && tone === 'azure' && isTaskStatusSpinning(session);
  const cancelState = cancellation?.states[`${workspaceId}:${sessionId}`];

  const taskRefPayload: InputDraftTaskRef = {
    sessionId: session.sessionId,
    title,
    status: session.status,
    anchorMessageId: originMessageId,
  };

  const failure = taskFailure(i18n, session, matterRun);
  const hadIndependentRejection = (session.verification?.reviewAttempts.length ?? 0) > 0
    || verificationV2?.semantic_verification?.state === 'rejected';
  const verificationNotice = !verifying && !blockedCode && session.verification?.outcome === 'failed' && hadIndependentRejection
    ? (session.verification.summary || (isZh ? '独立核验未通过，可展开核验查看详情或起草重跑请求。' : 'Independent verification failed.'))
    : '';
  const workingPlan = session.followUpEpoch === undefined || session.workingPlan?.epoch === session.followUpEpoch
    ? session.workingPlan : undefined;
  const blockedExecution = Boolean(pendingApproval || session.coordinationDecision || session.blockedReason
    || session.resourceBlocker || followUp?.owner === 'user');
  const stopping = session.status === 'stopping' || session.coordination?.phase === 'stopping';
  const running = session.status === 'running' && !ended && !verifying && !stopping
    && !blockedExecution && !session.queueReason && !session.queuedBehind?.length;
  const executionState = session.status === 'failed' || isVerificationFailed(session) ? 'failed'
    : stopping || session.status === 'paused' || session.status === 'cancelled' ? 'stopped'
      : session.blockedReason === 'waiting_parent_agent' && !pendingApproval && !session.coordinationDecision
        && !session.resourceBlocker && followUp?.owner !== 'user' ? 'waiting_parent_agent'
        : blockedExecution ? 'blocked' : running ? 'running' : 'inactive';
  // The plan can replace plain running copy. Actionable lifecycle states still
  // use the touch bar, and the same cancel action stays available beside Send.
  const showInlinePlan = Boolean(running && workingPlan?.steps.length);
  const cancelBusy = Boolean(cancelState?.pending || session.status === 'stopping');
  const onCancel: MouseEventHandler<HTMLButtonElement> | undefined = cancellation ? event => {
    const finishFocus = taskCancellationFocus(event.currentTarget);
    void cancellation.cancel({ ...session, title }, i18n).then(finishFocus, () => finishFocus(false));
  } : undefined;
  // Work opened from the task list has the bot breadcrumb but no matter route.
  // The jump only locates the originating message, on the lineage row.
  const originJump = !matterId && originMessageId ? (
    <button type="button" className="task-origin-jump" onClick={handleBackFromScene}>
      <PeerIcon name="chevronLeft" size={12} />
      {isZh ? '定位发起消息' : 'Jump to origin'}
    </button>
  ) : null;

  return (
    <div className="bot-task-workspace" role="region" aria-labelledby={titleId} ref={rootRef} data-status={session.status}>
      <div className="bot-task-stage">
        <TaskBranchLineage
          binding={session.deliveryBinding ?? matterRun?.deliveryBinding}
          matterGit={matterRun?.git}
          workspaceBinding={session.workspaceBinding}
          workspacePath={workspacePath}
          i18n={i18n}
          onOpen={() => onOpenInspectorTab('coordination')}
          accessory={originJump}
        />

        {(pendingApproval || approvalUnreadable) && <section className="bot-task-decision">
          <strong><PeerIcon name="info" size={16} />{isZh ? '待你决定' : 'Your decision'}</strong>
          {pendingApproval && <p>{pendingApproval.summary || (isZh ? '请确认是否执行该计划。' : 'Review this plan before it runs.')}</p>}
          {approvalUnreadable && <p role="alert">{isZh ? '审批状态待确认，请重新读取。' : 'Approval status is unconfirmed. Read it again.'}</p>}
          <div className="matter-actions">
            {approvalUnreadable && <button type="button" className="ui-button" onClick={() => void loadApprovals()}>{isZh ? '重试' : 'Retry'}</button>}
            {pendingApproval && <>
              <button type="button" className="ui-button" onClick={() => onOpenInspectorTab('coordination')}>{isZh ? '查看范围' : 'View scope'}</button>
              <button type="button" className="ui-button" disabled={approvalBusy || approvalUnreadable} onClick={() => void handleApprovalDecision('reject')}>{isZh ? '拒绝' : 'Reject'}</button>
              <button type="button" className="ui-button is-primary" disabled={approvalBusy || approvalUnreadable} onClick={() => void handleApprovalDecision('approve')}>{isZh ? '批准计划' : 'Approve plan'}</button>
            </>}
          </div>
        </section>}
        {verifyUnknown && <div className="bot-task-notice" data-tone="warn" role="alert">
          <span className="bot-task-notice-icon" aria-hidden="true"><PeerIcon name="warning" size={15} /></span>
          <span className="bot-task-notice-text">{isZh ? '核验状态待确认' : 'Verification status unconfirmed'}</span>
          <button type="button" className="bot-task-notice-action" onClick={async () => {
            try {
              const result = await clientApi.projectAgentGetSession({ sessionId, detail: 'report' });
              if (result?.ok && readDrawerSession(result.session)?.sessionId === sessionId) {
                await onRefreshSessions();
                taskReport.refresh();
                setVerifyUnknown(false);
              }
            } catch { setVerifyUnknown(true); }
          }}>{isZh ? '重读状态' : 'Refresh status'}</button></div>}
        {session.status !== 'unavailable' && (session.coordinationDecision || session.blockedReason === 'parent_decision_pending_delivery') ? (
          <div className="bot-task-coordination-facts">
            <CoordinationDecision workspaceId={workspaceId} i18n={i18n} available
              card={session.coordinationDecision} blockedReason={session.blockedReason} refresh={refreshCoordination} />
          </div>
        ) : null}

        {context?.question && !session.coordinationDecision ? (
          <div className="bot-task-notice" data-tone="warn" role="status">
            <span className="bot-task-notice-icon" aria-hidden="true"><PeerIcon name="info" size={15} /></span>
            <span className="bot-task-notice-text">
              {isZh ? `${profile.displayName} 正在等你答复：${context.question.content}` : `${profile.displayName} is asking: ${context.question.content}`}
            </span>
          </div>
        ) : null}

        {failure ? (
          <div className="bot-task-notice" data-tone="danger" role="status">
            <span className="bot-task-notice-icon" aria-hidden="true">
              <PeerIcon name="warning" size={15} />
            </span>
            <div className="bot-task-notice-body">
              <span className="bot-task-notice-text">
                {failure.plainText}
              </span>
              {failure.displayCode ? (
                <code className="bot-task-notice-code">{failure.displayCode}</code>
              ) : null}
            </div>
            <button type="button" className="bot-task-notice-action" onClick={() => onOpenInspectorTab('brief')}>
              {i18n.t('projectAgent.matterFailure.details')}
            </button>
          </div>
        ) : verificationNotice ? (
          <div className="bot-task-notice" data-tone="danger" role="status">
            <span className="bot-task-notice-icon" aria-hidden="true">
              <PeerIcon name="warning" size={15} />
            </span>
            <span className="bot-task-notice-text">{verificationNotice}</span>
            <button type="button" className="bot-task-notice-action" onClick={() => onOpenInspectorTab('verdict')}>
              {isZh ? '查看核验' : 'View verdict'}
            </button>
          </div>
        ) : null}

        {feedback ? (
          <div className="bot-task-notice" data-tone={feedback.error ? 'danger' : 'info'} role={feedback.error ? 'alert' : 'status'}>
            <span className="bot-task-notice-text">{feedback.text}</span>
          </div>
        ) : null}
        {cancelState?.failed ? (
          <div className="bot-task-notice" data-tone="danger" role="alert">
            <span className="bot-task-notice-icon" aria-hidden="true">
              <PeerIcon name="warning" size={15} />
            </span>
            <span className="bot-task-notice-text">{i18n.t(isAwaitingBotReport(session)
              ? 'projectAgent.task.withdrawFailed' : 'projectAgent.task.cancelFailed')}</span>
          </div>
        ) : null}

        {/* Primary Stage: Direct Native Worker Conversation Stream (full height, zero card chrome) */}
        <div className="bot-task-conversation-stage">
          {session.conversationId ? (
            <ConversationSceneDrawer
              embedded
              seamless
              task={sceneTask}
              workspaceId={workspaceId}
              workspacePath={workspacePath}
              conversationId={session.conversationId}
              conversationRevision={`${session.status}:${session.sourceRevision ?? ''}:${session.observationRevision ?? ''}:${liveTick}`}
              isLive={isLiveSession}
              title={title}
              transcriptContext={transcriptContext}
              i18n={i18n}
              isZh={isZh}
              onClose={handleBackFromScene}
              onOpenBot={handleBackFromScene}
            />
          ) : (
            <div className="bot-task-empty-stage">
              <PeerIcon
                name={spinning ? 'loader' : tone === 'danger' ? 'warning' : 'circle'}
                size={22}
                className={spinning ? 'motion-spin' : undefined}
              />
              <p className="bot-task-empty-copy">
                {session.workerOutput
                  ? session.workerOutput
                  : session.status === 'queued'
                    ? (isZh ? '子任务已排队，等待启动执行会话…' : 'Task queued, waiting to start execution session…')
                    : session.status === 'failed'
                      ? (isZh ? '任务在创建执行会话前已中止，可点击下方「起草重跑请求」。' : 'Stopped before the execution session started. Draft a rerun request below.')
                      : session.status === 'starting' ? (isZh ? '正在启动执行会话…' : 'Starting execution session…')
                        : statusLabel}
              </p>
            </div>
          )}
        </div>

        {running && session.workerPhase ? <WorkerProgress conversationId={session.conversationId} value={session.workerPhase} zh={isZh} /> : null}
        {matterId && matterRun ? <Finalization
          key={JSON.stringify([matterId, matterRun.sessionId, matterRun.followUpEpoch, matterRun.resultRevision])}
          workspaceId={workspaceId} matterId={matterId} run={matterRun} zh={isZh} presentation={session.presentation} refresh={onRefreshMatter} onReply={onReply}
        /> : null}
        {/* Bottom Docked Task Touch Bar + Follow-up Composer */}
        <div className="bot-composer-shell">
          <div className="bot-composer-unit bot-task-composer-unit">
            <TaskWorkingPlanStrip
              key={`${session.sessionId}:${session.followUpEpoch ?? 0}`}
              workingPlan={workingPlan}
              isZh={isZh}
              executionState={executionState}
            />
            <div className="bot-task-composer-frame">
              {!showInlinePlan ? <ComposerTouchBar
                kind="task"
                reportCompleted={reportCompleted}
                parentActive={parentActive}
                session={session}
                verificationV2={verificationV2}
                matterGit={matterRun?.git}
                hasPendingApproval={Boolean(pendingApproval)}
                verifyBusy={verifyBusy || verifyUnknown}
                cancelBusy={cancelBusy}
                i18n={i18n}
                onVerify={() => void handleReverify()}
                onCancel={onCancel}
                onCiteToBot={() => onCiteToBot(taskRefPayload)}
                onRerunDraft={() => onCiteToBot(
                  taskRefPayload,
                  isZh ? `请基于「${title}」的范围与验收标准重新执行。` : `Please re-run based on "${title}".`,
                )}
              /> : null}
              <TaskFollowUpComposer
                workspaceId={workspaceId}
                matterId={matterId}
                sessionId={sessionId}
                title={title}
                botDisplayName={profile.displayName}
                epoch={session.followUpEpoch ?? 0}
                answerTo={context?.question?.cardId}
                model={model}
                i18n={i18n}
                isZh={isZh}
                onFeedback={setFeedback}
                onCancel={showInlinePlan && !reportCompleted && canCancelTask(session.status, session.cancelable) ? onCancel : undefined}
                cancelBusy={cancelBusy}
              />
            </div>
          </div>
        </div>
      </div>

      <TaskEvidenceInspector
        id={inspectorId}
        overlay={overlayInspector}
        workspaceId={workspaceId}
        session={session}
        matterRun={matterRun}
        model={model}
        reportState={taskReport.state}
        hasReadReport={Boolean(taskReport.detail)}
        context={context}
        tab={inspectorTab}
        onSelectTab={onOpenInspectorTab}
        i18n={i18n}
        triggerRef={inspectorTriggerRef}
        onClose={onCloseInspector}
        onRetryReport={session.status === 'unavailable' ? onRefreshSessions : taskReport.refresh}
        onTaskConversation={onTaskConversation}
        onSelectSession={onOpenTask}
      />
    </div>
  );
}
