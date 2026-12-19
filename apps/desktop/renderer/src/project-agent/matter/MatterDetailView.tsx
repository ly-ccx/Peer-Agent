import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import {
  projectInputWasReceived,
  type AvailableAction,
  type Matter,
  type MatterActivity,
  type MatterRun,
} from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { subscribeVisibleClock } from '../../app/state/visibleClock';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { PeerIcon } from '../../ui/icons';
import { BotInputDeliveryControl } from '../conversation/BotRecoveryControl';
import * as directApprovalsMod from '../conversation/DirectToolApprovalCards';
import { useLiveToolReveal } from '../conversation/useLiveToolReveal';
import { isActivityRunning } from '../state/botActivityState';
import type { BotWorkIndex } from '../state/botWorkState';
import { suppressExecutionFailureBanner } from '../state/deliveryBanner';
import {
  isActiveMatterStatus,
  isActiveReviewPhase,
  latestMatterRunFailure,
  matterPresentation,
  presentationPhaseToDisplay,
} from '../state/matterDisplayState';
import { matterFailureCopy } from '../state/matterFailurePresentation';
import { activityToolProgress, replyActivityLabel } from '../state/replyActivityLabel';
import { traceDuration } from '../state/replyTraceState';
import { useTaskCancellation } from '../state/TaskCancellation';
import { formatDuration } from '../state/taskExecutionDuration';
import { useProjection } from '../state/useBotProjection';
import {
  buildLiveRunProgress,
  matterCancelConfirmCopy,
  matterCancelReason,
  matterForceCloseReason,
  matterHasLiveRun,
  matterWaitReason,
  revisionOperationId,
  submitMatterRevision,
  type DossierTab,
  type TimelineMessageHint,
} from './collaboration';
import {
  selectActiveMatterRuns,
  selectMatterFocusSlot,
  statusDotToneFromPresentation,
} from './focusSlot';
import { MatterDetailsPanel, ParallelRunsList } from './MatterDetailsPanel';
import { MatterDossier } from './MatterDossier';
import type { OpenMatterEvidence } from './MatterEvidence';
import { MatterFocusSlot } from './MatterFocusSlot';
import { createMatterOperationIds, matterDisplayTitle, matterRunKey, resolveReviewStartedAt, type useMatterDetail } from './matterState';
import { MatterWaitLinks } from './MatterWaitLinks';
import { runSession } from './MatterPrimitives';

type MatterDetailRead = ReturnType<typeof useMatterDetail>;
type DecisionAnswer = { optionId: string; text?: never } | { optionId?: never; text: string };

export type MatterDetailActionsHandle = {
  readonly canCancel: boolean;
  readonly canReopen: boolean;
  readonly canRerun: boolean;
  readonly hasMainChatReply: boolean;
  readonly latestRun?: MatterRun;
  readonly askCancel: () => void;
  readonly askReopen: () => void;
  readonly rerun: () => void;
  readonly jumpMainChat: () => void;
};

const WIDE_CONTAINER_MIN_PX = 680;

function useReviewClock(running: boolean): number {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!running) return;
    return subscribeVisibleClock(tickNow => {
      setNow(tickNow);
      return 1_000;
    });
  }, [running]);
  return now;
}

function useContainerWide(
  ref: { current: HTMLElement | null },
  explicitWide: boolean | undefined,
): boolean {
  const [measuredWide, setMeasuredWide] = useState(false);
  useEffect(() => {
    if (explicitWide) {
      setMeasuredWide(true);
      return;
    }
    const node = ref.current;
    if (!node || typeof ResizeObserver === 'undefined') {
      setMeasuredWide(false);
      return;
    }
    const update = () => {
      setMeasuredWide(node.clientWidth >= WIDE_CONTAINER_MIN_PX);
    };
    update();
    const observer = new ResizeObserver(entries => {
      const width = entries[0]?.contentRect.width ?? node.clientWidth;
      setMeasuredWide(width >= WIDE_CONTAINER_MIN_PX);
    });
    observer.observe(node);
    return () => observer.disconnect();
  }, [ref, explicitWide]);
  return Boolean(explicitWide) || measuredWide;
}

export function MatterDetailView({
  workspaceId,
  matterId,
  focusDecision,
  focusRequest,
  dossier,
  diffPath,
  read,
  hidden,
  wide,
  workIndex,
  i18n,
  isZh,
  botName,
  onOrigin,
  onRun,
  onEvidence,
  onOpenPermissions,
  askCancelRef,
  actionsHandleRef,
  replyTarget,
}: {
  replyTarget?: { id: string };
  workspaceId: string;
  matterId: string;
  focusDecision?: boolean;
  focusRequest?: object;
  dossier?: DossierTab | 'details' | 'runs';
  diffPath?: string;
  read: MatterDetailRead;
  hidden: boolean;
  wide?: boolean;
  workIndex: BotWorkIndex;
  i18n: I18nRuntime;
  isZh: boolean;
  botName?: string;
  onOrigin?: (messageId: string, groupId?: string) => void;
  onRun: (run: MatterRun) => void;
  onEvidence: OpenMatterEvidence;
  onOpenPermissions?: () => void;
  askCancelRef?: { current: (() => void) | null };
  actionsHandleRef?: { current: MatterDetailActionsHandle | null };
}) {
  const detail = read.value;
  const projection = useProjection();
  const taskCancellation = useTaskCancellation();
  const projected = projection?.snapshot?.items.find(m => m.matterId === matterId);
  const matter = detail?.matter;
  const runs = detail?.runs ?? [];
  const authoritativePresentation = projected?.presentation ?? matter?.presentation;

  const [dossierOverride, setDossierOverride] = useState<DossierTab | 'details' | 'runs' | undefined>(dossier);
  useEffect(() => { setDossierOverride(dossier); }, [dossier, matterId]);

  const scroll = useRef<HTMLDivElement>(null);
  const focusRestore = useRef<{ run: string; top: number } | null>(null);
  const composition = useCompositionGuard();
  const textarea = useRef<HTMLTextAreaElement>(null);
  const [noteExpanded, setNoteExpanded] = useState(false);
  const [draft, setDraft] = useState('');
  const [mode, setMode] = useState<'message' | 'comment'>('comment');
  const [quote, setQuote] = useState<MatterActivity | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [change, setChange] = useState<'reopen' | 'cancel' | null>(null);
  const [revisionOpen, setRevisionOpen] = useState(false);
  const operation = useRef(createMatterOperationIds());
  const lifecycle = useRef(createMatterOperationIds());
  const confirmation = useRef(createMatterOperationIds());
  const submitLock = useRef(false);
  const [reply, setReply] = useState<{ id: string }>();
  useEffect(() => { if (replyTarget) setReply(replyTarget); }, [replyTarget]);
  const rerunOperation = useRef(createMatterOperationIds());
  const [queued, setQueued] = useState<string>();
  const receivedRun = useRef<string | undefined>(undefined);

  useEffect(() => {
    setNoteExpanded(false);
    setDraft('');
    setQuote(null);
    setMode('comment');
    setChange(null);
    setRevisionOpen(false);
    setError('');
  }, [matterId]);

  const isWide = useContainerWide(scroll, wide);
  const directApprovalHook = directApprovalsMod.useDirectToolApprovalCards;
  const directApprovals = directApprovalHook
    ? directApprovalHook(workspaceId, hidden ? null : matterId)
    : [];

  const latestRun = runs[0];
  const activeRunId = matter && 'activeRunId' in matter ? matter.activeRunId : null;
  const generation = JSON.stringify([workspaceId, matterId, matter?.status, activeRunId, latestRun?.sessionId, latestRun?.followUpEpoch, latestRun?.state]);
  const rerunQueued = queued === generation
    || read.messages.some(message => message.pending)
    || Boolean(read.pendingInputs?.some(item => item.threadTarget.kind === 'matter' && item.threadTarget.matterId === matterId));
  const finalizing = projection
    ? projected?.finalization.status === 'running'
    : Boolean(latestRun?.finalizationState?.kind === 'queued' || latestRun?.finalizationState?.kind === 'running');
  const recoverable = projection
    ? projection.actions.some(a => a.kind === 'retry_finalization' && projected?.actionIds.includes(a.actionId))
    : latestRun?.finalizationState?.kind === 'exhausted' || Boolean(latestRun?.exhaustedWake?.canRetry);

  useEffect(() => {
    if (queued && queued !== generation) {
      receivedRun.current = undefined;
      setQueued(undefined);
      rerunOperation.current.clear();
    }
  }, [generation, queued]);

  const decision = matter?.needsYouDecision?.answerReceiptId ? null : matter?.needsYouDecision;
  const host = botName || (isZh ? '主机器人' : 'Bot');
  const decisionCard = useRef<HTMLDivElement>(null);
  const focusedRequest = useRef<string | undefined>(undefined);

  useLayoutEffect(() => { focusedRequest.current = undefined; }, [focusRequest, matterId, focusDecision]);
  useLayoutEffect(() => {
    const gate = matter?.openGate;
    if (!hidden && focusDecision && gate && focusedRequest.current !== gate.gateId) {
      const title = scroll.current?.querySelector<HTMLElement>('.decision-gate-question h3');
      if (title) {
        focusedRequest.current = gate.gateId;
        title.scrollIntoView({ block: 'nearest' });
        title.focus({ preventScroll: true });
      }
    }
    if (!hidden && focusDecision && decision && decisionCard.current && focusedRequest.current === undefined) {
      focusedRequest.current = decision.requestId;
      decisionCard.current?.scrollIntoView({ block: 'nearest' });
      decisionCard.current?.focus({ preventScroll: true });
    }
    if (!hidden && focusDecision && !gate && !decision) {
      const action = scroll.current?.querySelector<HTMLButtonElement>('[data-matter-action], [data-presentation-action]');
      if (action && focusedRequest.current !== (action.dataset.matterAction || action.dataset.presentationAction)) {
        focusedRequest.current = action.dataset.matterAction || action.dataset.presentationAction;
        action.scrollIntoView({ block: 'nearest' });
        action.focus({ preventScroll: true });
      }
    }
  }, [hidden, focusDecision, focusRequest, decision, matter, runs]);

  useLayoutEffect(() => {
    if (hidden || !focusRestore.current || !scroll.current) return;
    const anchor = focusRestore.current;
    focusRestore.current = null;
    scroll.current.scrollTop = anchor.top;
    scroll.current.querySelector<HTMLElement>(`[data-matter-run="${CSS.escape(anchor.run)}"]`)?.focus({ preventScroll: true });
  }, [hidden]);

  useEffect(() => {
    if (read.threadError !== 'MATTER_HISTORY_WITHHELD') return;
    setQuote(null);
  }, [read.threadError]);

  const messages = useMemo<ReadonlyMap<string, TimelineMessageHint>>(
    () => new Map(read.messages.map(message => [message.id, { content: message.content, turnId: message.turnId }])),
    [read.messages],
  );

  const actions = matter?.actions;
  const presented = matter
    ? matterPresentation({
      ...matter,
      runs,
      ...(authoritativePresentation ? { presentation: authoritativePresentation } : {}),
    })
    : null;
  const parentWait = presented?.hintKey === 'projectAgent.workPanel.lifecycle.wait.parent_bot'
    ? i18n.t('projectAgent.workPanel.lifecycle.workerQuestion')
    : undefined;
  const botReview = projection
    ? projection.actions.some(a => a.kind === 'candidate_review' && projected?.actionIds.includes(a.actionId))
    : presented?.display === 'review';
  const reviewPhase = presented?.reviewPhase;
  const isReviewActive = isActiveReviewPhase(reviewPhase);
  const isReviewFailed = reviewPhase === 'review_failed';
  const awaitingConfirmation = projection ? botReview : reviewPhase === 'awaiting_confirmation';
  const presentationOwnsNeedsUser = Boolean(
    authoritativePresentation?.actions.some(a =>
      a.kind === 'inspect_dirty_worktree'
      || a.kind === 'ask_worker_commit'
      || a.kind === 'discard_worktree'
      || a.kind === 'reconcile_unknown'
      || a.kind === 'open_permissions',
    ),
  );
  const ownerWait = !presentationOwnsNeedsUser
    && presented?.display === 'attention'
    && (!matter?.openGate || awaitingConfirmation);
  const failedRun = matter ? latestMatterRunFailure(matter, runs) : undefined;

  const authoritativeTerminal = authoritativePresentation?.phase === 'cancelled' || authoritativePresentation?.phase === 'done';
  const canCancel = Boolean(
    matter
    && !authoritativeTerminal
    && (actions?.cancel ?? (matter.status !== 'cancelled' && !matter.cancelSettling)),
  );
  const canReopen = Boolean(matter && (actions?.reopen ?? matter.status === 'delivered'));
  const canRerun = Boolean(
    matter
    && !finalizing
    && !rerunQueued
    && authoritativePresentation?.phase !== 'running'
    && authoritativePresentation?.phase !== 'settling',
  );

  // Resolve main chat reply / origin anchor for P4 jump link & overflow menu
  const source = matter?.source;
  const originMessageId = source?.validity === 'available'
    ? (source.originKind === 'group_chat' ? source.originMessageId : source.messageId)
    : (!source ? matter?.originMessageId : undefined);
  const originGroupId = source?.validity === 'available' && source.originKind === 'group_chat'
    ? source.originGroupChatId
    : undefined;
  const ackedReplyId = projected?.timeline.status === 'acked' ? projected.timeline.messageId : undefined;
  const completedReplyId = latestRun?.finalizationState?.kind === 'completed'
    ? latestRun.finalizationState.replyMessageId
    : undefined;
  const mainChatTargetId = ackedReplyId || completedReplyId;
  const hasMainChatReply = Boolean(mainChatTargetId);

  const jumpMainChat = useCallback(() => {
    if (mainChatTargetId && onOrigin) {
      onOrigin(mainChatTargetId, originGroupId);
    } else if (mainChatTargetId) {
      setReply({ id: mainChatTargetId });
    }
  }, [mainChatTargetId, onOrigin, originGroupId]);

  const send = useCallback(async (answer?: DecisionAnswer) => {
    if (!matter || submitLock.current || (!answer && composition.active())) return;
    const text = draft.trim();
    if (!answer && !text) return;
    submitLock.current = true;
    setBusy(true);
    setError('');
    const request = decision && answer
      ? { requestId: decision.requestId, decisionRevision: decision.coordinationRevision, ...answer }
      : null;
    const submitted = request ? { answer: request, revision: matter.revision }
      : { text, mode, quote: quote?.seq };
    const operationId = operation.current.for(submitted);
    try {
      const result = request
        ? await clientApi.projectMatter({
          method: 'answer_decision',
          workspaceId,
          matterId,
          operationId,
          revision: matter.revision,
          briefRevision: matter.briefRevision,
          answer: request,
        })
        : mode === 'comment'
          ? await clientApi.projectMatter({ method: 'comment', workspaceId, matterId, operationId, body: text })
          : await clientApi.projectAgentSubmitInput({
            workspaceId,
            matterId,
            inputId: operationId,
            text: quote ? `> #${quote.seq} ${quote.body.replaceAll('\n', '\n> ')}\n\n${text}` : text,
            surface: 'desktop',
          });
      const received = request || mode === 'comment'
        ? result.ok
        : projectInputWasReceived(result, workspaceId, operationId);
      if (!received) {
        setError('code' in result && result.code ? result.code : 'MATTER_UNAVAILABLE');
        return;
      }
      operation.current.clear();
      if (!answer) {
        setDraft(current => (current.trim() === text ? '' : current));
        setQuote(current => (current?.seq === quote?.seq ? null : current));
        setNoteExpanded(false);
        if (mode === 'comment') setDossierOverride('timeline');
      }
      await read.reload();
    } catch {
      setError('MATTER_UNAVAILABLE');
    } finally {
      submitLock.current = false;
      setBusy(false);
    }
  }, [matter, composition, draft, decision, mode, quote, workspaceId, matterId, read]);

  async function changeStatus() {
    if (!matter || !change || submitLock.current) return;
    const reason = change === 'cancel'
      ? matterCancelReason('', isZh)
      : (isZh ? '用户手动重开' : 'Reopened by user');
    const payload = { method: change, workspaceId, matterId, revision: matter.revision, reason };
    submitLock.current = true;
    setBusy(true);
    setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: lifecycle.current.for(payload) });
      if (!result.ok) { setError(result.code); return; }
      lifecycle.current.clear();
      setChange(null);
      await Promise.all([read.reload(), projection?.refresh()]);
    } catch {
      setError('MATTER_UNAVAILABLE');
    } finally {
      submitLock.current = false;
      setBusy(false);
    }
  }

  async function reconcileAndClose(labelReason?: string) {
    if (!matter || submitLock.current) return;
    const forceReason = labelReason?.trim() || (isZh ? '人工核对并关闭' : 'Reconciled and closed by user');
    const payload = {
      method: 'force_close' as const,
      workspaceId,
      matterId,
      revision: matter.revision,
      briefRevision: matter.briefRevision,
      forceReason,
      reconcileUnknown: true,
    };
    submitLock.current = true;
    setBusy(true);
    setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: lifecycle.current.for(payload) });
      if (!result.ok) { setError(result.code); return; }
      lifecycle.current.clear();
      setChange(null);
      await Promise.all([read.reload(), projection?.refresh()]);
    } catch {
      setError('MATTER_UNAVAILABLE');
    } finally {
      submitLock.current = false;
      setBusy(false);
    }
  }

  async function closeNow() {
    if (!matter || submitLock.current) return;
    submitLock.current = true;
    setBusy(true);
    setError('');
    try {
      const preview = await clientApi.projectMatter({ method: 'close_preview', workspaceId, matterId });
      if (!preview.ok) { setError(preview.code); return; }
      const blockers = preview.closingBlockers ?? [];
      const version = {
        workspaceId,
        matterId,
        revision: preview.revision,
        briefRevision: preview.briefRevision,
        operationId: crypto.randomUUID(),
      };
      const result = blockers.length
        ? await clientApi.projectMatter({ ...version, method: 'force_close', forceReason: matterForceCloseReason('', isZh) })
        : await clientApi.projectMatter({ ...version, method: 'close' });
      if (!result.ok) { setError(result.code); return; }
      setRevisionOpen(false);
      await read.reload();
    } catch {
      setError('MATTER_UNAVAILABLE');
    } finally {
      submitLock.current = false;
      setBusy(false);
    }
  }

  const rerun = useCallback(async () => {
    if (!matter || submitLock.current || rerunQueued || receivedRun.current === generation || finalizing) return;
    submitLock.current = true;
    setBusy(true);
    setError('');
    const inputId = rerunOperation.current.for(generation);
    try {
      const result = await clientApi.projectAgentSubmitInput({
        workspaceId,
        matterId,
        inputId,
        surface: 'desktop',
        text: i18n.t('projectAgent.matterDetail.runAgainPrompt'),
      });
      if (!projectInputWasReceived(result, workspaceId, inputId)) throw Error();
      receivedRun.current = generation;
      setQueued(generation);
      void read.reload();
    } catch {
      setError('RERUN_FAILED');
    } finally {
      submitLock.current = false;
      setBusy(false);
    }
  }, [matter, rerunQueued, generation, finalizing, workspaceId, matterId, i18n, read]);

  async function confirmOwner() {
    if (!matter || submitLock.current) return;
    if (!awaitingConfirmation) {
      await closeNow();
      return;
    }
    submitLock.current = true;
    setBusy(true);
    setError('');
    const inputId = confirmation.current.for({
      matterId,
      sessionId: latestRun?.sessionId,
      epoch: latestRun?.followUpEpoch,
      version: projected?.version ?? matter.revision,
    });
    try {
      const result = await clientApi.projectAgentSubmitInput({
        workspaceId,
        matterId,
        inputId,
        surface: 'desktop',
        text: i18n.t('projectAgent.matterReview.confirmPrompt'),
      });
      if (!projectInputWasReceived(result, workspaceId, inputId)) {
        setError('code' in result && result.code ? result.code : 'MATTER_UNAVAILABLE');
        return;
      }
      await read.reload();
    } catch {
      setError('MATTER_UNAVAILABLE');
    } finally {
      submitLock.current = false;
      setBusy(false);
    }
  }

  async function retryFinalization() {
    if (!matter || submitLock.current || rerunQueued) return;
    const projAction = projection?.actions.find(
      a => projected?.actionIds.includes(a.actionId) && a.kind === 'retry_finalization',
    );
    if (projAction && projection) {
      await projection.act(projAction);
      return;
    }
    const wake = latestRun?.finalizationState?.kind === 'exhausted'
      ? latestRun.finalizationState
      : latestRun?.exhaustedWake;
    if (!wake?.canRetry) {
      await read.reload();
      return;
    }
    submitLock.current = true;
    setBusy(true);
    setError('');
    try {
      const result = await clientApi.projectMatter({
        method: 'retry_finalization',
        workspaceId,
        matterId,
        operationId: crypto.randomUUID(),
        sessionId: wake.sessionId,
        followUpEpoch: wake.followUpEpoch,
        resultRevision: wake.resultRevision,
        outboxId: wake.outboxId,
        manualRetries: wake.manualRetries,
      });
      if (!result.ok) setError(result.code);
      await read.reload();
    } catch {
      setError('MATTER_UNAVAILABLE');
    } finally {
      submitLock.current = false;
      setBusy(false);
    }
  }

  useEffect(() => {
    if (!askCancelRef) return undefined;
    askCancelRef.current = canCancel ? () => setChange(current => (current === 'cancel' ? null : 'cancel')) : null;
    return () => { askCancelRef.current = null; };
  }, [askCancelRef, canCancel]);

  useEffect(() => {
    if (!actionsHandleRef) return undefined;
    actionsHandleRef.current = matter ? {
      canCancel,
      canReopen,
      canRerun,
      hasMainChatReply,
      latestRun,
      askCancel: () => setChange(current => (current === 'cancel' ? null : 'cancel')),
      askReopen: () => setChange('reopen'),
      rerun: () => { void rerun(); },
      jumpMainChat,
    } : null;
    return () => { actionsHandleRef.current = null; };
  }, [actionsHandleRef, matter, canCancel, canReopen, canRerun, hasMainChatReply, latestRun, rerun, jumpMainChat]);

  const refresh = () => { setError(''); void read.reload(); };
  const copy = error === 'RERUN_FAILED' ? null : error || read.error;
  const target = matter ? matterDisplayTitle(matter) : null;

  const liveActivity = isReviewActive && isActivityRunning(read.activity ?? null) ? (read.activity ?? undefined) : undefined;
  const showLiveTool = useLiveToolReveal(liveActivity);
  const liveReviewAction = useMemo(() => {
    if (!liveActivity) return null;
    const base = replyActivityLabel(liveActivity, i18n, { showActiveTool: showLiveTool, includeProgress: true });
    if (!base) return null;
    const { failures } = activityToolProgress(liveActivity);
    return failures > 0 ? `${base} · ${i18n.t('projectAgent.trace.issuesCount', { count: failures })}` : base;
  }, [liveActivity, i18n, showLiveTool]);

  const reviewStartedAt = isReviewActive
    ? resolveReviewStartedAt({
      activity: read.activity ?? null,
      candidateReview: matter?.candidateReview,
      latestRun,
    })
    : undefined;
  const reviewNow = useReviewClock(Boolean(reviewStartedAt && !hidden));
  const reviewElapsed = reviewStartedAt
    ? traceDuration(Math.max(0, reviewNow - Date.parse(reviewStartedAt)))
    : undefined;

  const liveProgress = useMemo(() => buildLiveRunProgress(runs, isZh), [runs, isZh]);
  const failureCopy = matterFailureCopy(i18n, failedRun, presented?.display, 'detail', authoritativePresentation);
  const locale: 'zh' | 'en' = isZh ? 'zh' : 'en';
  const durationText = formatDuration(authoritativePresentation?.durationMs, i18n.locale);

  const openNoteComposerWithDraft = (nextMode: 'message' | 'comment', text?: string) => {
    setMode(nextMode);
    if (text !== undefined) setDraft(text);
    setNoteExpanded(true);
    requestAnimationFrame(() => textarea.current?.focus({ preventScroll: true }));
  };

  function handlePresentationAction(action: AvailableAction) {
    if (!action.enabled) return;
    switch (action.kind) {
      case 'inspect_dirty_worktree':
      case 'merge_worktree':
        setDossierOverride('diff');
        return;
      case 'ask_worker_commit':
        openNoteComposerWithDraft(
          'message',
          isZh
            ? '请检查托管工作树里的未提交改动，确认无误后补做一次干净的 Git commit，再回报最新提交。'
            : 'Please review the uncommitted changes in the managed worktree, create a clean Git commit, and report back.',
        );
        return;
      case 'discard_worktree':
        openNoteComposerWithDraft(
          'message',
          isZh
            ? '请丢弃托管工作树里的未提交改动并恢复干净状态。'
            : 'Please discard the uncommitted changes in the managed worktree and restore a clean state.',
        );
        return;
      case 'retry_finalization':
      case 'reconcile_unknown': {
        const mappedKind = action.kind === 'retry_finalization' ? 'retry_finalization' : 'reconcile';
        const projAction = projection?.actions.find(
          a => projected?.actionIds.includes(a.actionId) && a.kind === mappedKind,
        );
        if (projAction && projection) {
          void projection.act(projAction);
        } else if (action.kind === 'reconcile_unknown') {
          if (latestRun) onRun(latestRun);
          else void reconcileAndClose(action.label[locale]);
        } else {
          void retryFinalization();
        }
        return;
      }
      case 'answer_gate':
        decisionCard.current?.scrollIntoView({ block: 'center' });
        decisionCard.current?.focus({ preventScroll: true });
        return;
      case 'rerun_matter':
        void rerun();
        return;
      case 'close_matter': {
        const useReconcileClose = authoritativePresentation?.phase === 'effect_unknown'
          || Boolean(matter?.legacyCompat)
          || matter?.status === 'waiting'
          || matter?.status === 'pending'
          || (matter?.status === 'delivered' && authoritativePresentation?.phase !== 'done');
        if (useReconcileClose) {
          void reconcileAndClose(action.label[locale]);
        } else {
          setChange('cancel');
        }
        return;
      }
      case 'open_permissions':
        if (onOpenPermissions) {
          onOpenPermissions();
        } else if (typeof window !== 'undefined') {
          window.dispatchEvent(new CustomEvent('peer:open-bot-permissions', { detail: { workspaceId } }));
        }
        return;
      case 'open_detail':
        setDossierOverride(
          matter?.legacyCompat && !matter.specArtifact?.relativePath && !matter.latestReportArtifact?.relativePath
            ? 'timeline'
            : 'report',
        );
        return;
    }
  }

  function handleStopRun(run: MatterRun) {
    const session = runSession(run, workIndex);
    if (taskCancellation && session) {
      void taskCancellation.cancel(session, i18n);
      return;
    }
    setChange('cancel');
  }

  const handleOpenRunWithRestore = (run: MatterRun) => {
    focusRestore.current = { run: matterRunKey(run), top: scroll.current?.scrollTop ?? 0 };
    onRun(run);
  };

  const activeRuns = matter ? selectActiveMatterRuns(runs, matter, authoritativePresentation) : [];
  const attentionReasonKey = matter?.attention?.needsAttention
    ? (`projectAgent.gate.${matter.attention.reason}` as const)
    : undefined;
  const attentionReasonRaw = attentionReasonKey ? i18n.t(attentionReasonKey) : undefined;
  const attentionReasonLabel = attentionReasonRaw && attentionReasonRaw !== attentionReasonKey
    ? attentionReasonRaw
    : undefined;

  const focusSlotModel = matter && presented
    ? selectMatterFocusSlot({
      matter,
      runs,
      presentation: authoritativePresentation,
      projected,
      presented,
      directApprovals,
      liveProgress,
      liveReviewAction,
      reviewElapsed,
      isReviewActive,
      isReviewFailed,
      awaitingConfirmation,
      ownerWait,
      finalizing,
      recoverable,
      failedRun,
      failureTitle: failureCopy.title,
      failureReason: failureCopy.reason,
      parentWait: parentWait ?? (matter.waiting?.reason ? matterWaitReason(matter.waiting.reason, isZh) : undefined),
      durationLabel: durationText,
      hasMainChatReply,
      canReopen,
      isZh,
      botName: host,
      attentionReasonLabel,
    })
    : null;

  const statusDisplay = authoritativePresentation
    ? presentationPhaseToDisplay(authoritativePresentation.phase)
    : (presented?.display ?? 'idle');
  const statusActive = authoritativePresentation
    ? (authoritativePresentation.phase === 'running' || authoritativePresentation.phase === 'settling')
    : isActiveMatterStatus(statusDisplay, presented?.reviewPhase);
  const badgeText = authoritativePresentation
    ? authoritativePresentation.badgeLabel[locale]
    : (presented ? i18n.t(presented.labelKey) : '');
  const dotTone = statusDotToneFromPresentation(authoritativePresentation?.tone, statusDisplay, isReviewFailed);

  const inlineReportSummary = projected?.finalization.summary
    || (latestRun?.finalizationState?.kind === 'completed' ? latestRun.finalizationState.summary : undefined)
    || matter?.delivery?.summary;

  const createdAt = detail?.activities.find(item => item.kind === 'created')?.createdAt;
  const isComposerExpanded = noteExpanded || draft.length > 0 || Boolean(quote);

  const coverNode = detail && matter ? (
    <header className="matter-v2-cover">
      <h2 className="matter-v2-title">{matter.title}</h2>
      <div className="matter-v2-meta">
        <div className="matter-v2-meta-left">
          <span
            className="matter-v2-status matter-ledger-status"
            data-status={statusDisplay}
            data-tone={authoritativePresentation?.tone}
            data-phase={authoritativePresentation?.phase}
            data-lifecycle={presented?.lifecycle}
            data-review-phase={presented?.reviewPhase}
            data-active={statusActive ? 'true' : undefined}
            data-dot-tone={dotTone}
            title={authoritativePresentation?.detailLine?.[locale] ?? (!projection && presented?.hintKey ? i18n.t(presented.hintKey) : undefined)}
          >
            <span>{badgeText}</span>
            {!authoritativePresentation && !projection && presented?.hintKey ? (
              <span className="matter-lifecycle-hint">{i18n.t(presented.hintKey)}</span>
            ) : null}
          </span>
          {durationText ? (
            <>
              <span className="matter-v2-sep" aria-hidden="true">·</span>
              <span className="matter-v2-duration matter-ledger-duration">{durationText}</span>
            </>
          ) : null}
          <span className="matter-v2-sep" aria-hidden="true">·</span>
          <span className="matter-v2-owner">{host}</span>
        </div>
        <div className="matter-v2-meta-right">
          {activeRuns.length >= 2 ? (
            <span className="matter-v2-runs-pill">
              <PeerIcon name="blocks" size={12} />
              <span>{isZh ? `${activeRuns.length} 个现场` : `${activeRuns.length} runs`}</span>
            </span>
          ) : latestRun ? (
            <button
              type="button"
              className="matter-quiet-link"
              onClick={() => handleOpenRunWithRestore(latestRun)}
            >
              <span>{isZh ? `执行现场 #${runs.length}` : `Run #${runs.length}`}</span>
              <PeerIcon name="chevronRight" size={12} />
            </button>
          ) : null}
        </div>
      </div>
      {matter.waitLinks?.length ? <MatterWaitLinks links={matter.waitLinks} isZh={isZh} /> : null}
    </header>
  ) : null;

  const focusNode = detail && matter && focusSlotModel ? (
    <>
      <MatterFocusSlot
        slot={focusSlotModel}
        workspaceId={workspaceId}
        matterId={matterId}
        i18n={i18n}
        isZh={isZh}
        host={host}
        busy={busy || Boolean(projection?.busy)}
        rerunQueued={rerunQueued}
        finalizing={finalizing}
        decisionEnabled={actions?.answer !== false || (matter.openGate?.status === 'open' && matter.status !== 'cancelled' && matter.status !== 'delivered' && !matter.cancelSettling)}
        decisionCardRef={decisionCard}
        onAction={handlePresentationAction}
        onLegacyDecisionAnswer={answer => void send(answer)}
        onReconcileInspect={() => {
          if (latestRun) handleOpenRunWithRestore(latestRun);
          else setDossierOverride('timeline');
        }}
        onReconcileClose={() => void reconcileAndClose()}
        onOwnerConfirm={() => void confirmOwner()}
        onToggleRevision={() => setRevisionOpen(open => !open)}
        onRun={handleOpenRunWithRestore}
        onStopRun={handleStopRun}
        onRerun={() => void rerun()}
        onRetryFinalization={() => void retryFinalization()}
        onOpenDiff={() => setDossierOverride('diff')}
        onJumpMainChat={hasMainChatReply ? jumpMainChat : undefined}
        onReopen={canReopen ? () => setChange('reopen') : undefined}
      />
      {revisionOpen ? (
        <MatterRevisionDrawer
          workspaceId={workspaceId}
          matterId={matterId}
          revision={matter.revision}
          isZh={isZh}
          owner={ownerWait}
          busy={busy}
          onClose={() => setRevisionOpen(false)}
          onAccepted={refresh}
        />
      ) : null}
      <BotInputDeliveryControl
        workspaceId={workspaceId}
        matterId={matterId}
        blocker={suppressExecutionFailureBanner(read.deliveryBlocker, read.messages) ? null : read.deliveryBlocker ?? null}
        i18n={i18n}
        reload={() => void read.reload()}
      />
      {read.pendingInputsErrorCode ? (
        <p className="matter-diff-note" role="status">{i18n.t('projectAgent.delivery.queueUnavailable')}</p>
      ) : null}
    </>
  ) : null;

  const detailsNode = detail && matter ? (
    <MatterDetailsPanel
      workspaceId={workspaceId}
      matter={matter}
      runs={runs}
      activities={detail.activities}
      workIndex={workIndex}
      presentation={authoritativePresentation}
      i18n={i18n}
      isZh={isZh}
      parentWait={parentWait}
      createdAt={createdAt}
      hasMoreRuns={detail.nextRunOffset !== null}
      onLoadMoreRuns={detail.nextRunOffset !== null ? () => void read.loadRuns() : undefined}
      onRun={handleOpenRunWithRestore}
      onEvidence={onEvidence}
      onOrigin={onOrigin}
      onRefresh={refresh}
      compactSide={isWide}
    />
  ) : null;

  const parallelRunsNode = detail && matter && activeRuns.length >= 2 ? (
    <ParallelRunsList
      runs={runs}
      matter={matter}
      workIndex={workIndex}
      i18n={i18n}
      isZh={isZh}
      onRun={handleOpenRunWithRestore}
    />
  ) : null;

  const dossierNode = detail && matter ? (
    <MatterDossier
      replyTarget={hidden ? undefined : reply}
      workspaceId={workspaceId}
      matter={matter}
      presentation={authoritativePresentation}
      inlineReportSummary={inlineReportSummary}
      isZh={isZh}
      i18n={i18n}
      botName={host}
      hideRevision={botReview || ownerWait || focusSlotModel?.priority === 'P1' || focusSlotModel?.kind === 'dirty_worktree'}
      isWide={isWide}
      dossier={dossierOverride}
      diffPath={diffPath}
      onRefresh={refresh}
      activities={detail.activities}
      runs={runs}
      workIndex={workIndex}
      messages={messages}
      detailsContent={detailsNode}
      parallelRunsContent={parallelRunsNode}
      onRun={handleOpenRunWithRestore}
      onEvidence={onEvidence}
      onQuote={activity => {
        setQuote(activity);
        openNoteComposerWithDraft('message');
      }}
      hasMoreActivities={detail.nextActivitySeq !== null}
      onLoadMoreActivities={() => void read.loadActivities()}
      threadError={read.threadError}
      hasPendingMessage={read.messages.some(message => message.pending)}
    />
  ) : null;

  return (
    <main
      className="matter-detail"
      hidden={hidden}
      data-wide={isWide ? 'true' : undefined}
      aria-label={target ?? i18n.t('projectAgent.matterDetail.label')}
    >
      {matter && change ? (
        <MatterStatusConfirm
          kind={change}
          number={matter.number}
          live={matterHasLiveRun(runs)}
          isZh={isZh}
          busy={busy}
          onConfirm={() => void changeStatus()}
          onDismiss={() => setChange(null)}
        />
      ) : null}

      <div ref={scroll} className="matter-detail-scroll">
        <div className={`matter-detail-body${isWide ? ' is-wide' : ''}`}>
          {copy ? (
            <div className="matter-feedback" role="status">
              <span>{i18n.t('projectAgent.matterDetail.operationIncomplete')} ({copy})</span>
              <button className="matter-ghost" type="button" onClick={refresh}>
                {i18n.t('projectAgent.matterDetail.refresh')}
              </button>
            </div>
          ) : null}

          {detail && matter ? (
            isWide ? (
              <>
                <div className="matter-v2-wide-main">
                  {coverNode}
                  {dossierNode}
                </div>
                <div className="matter-v2-wide-side">
                  {focusNode}
                  {detailsNode}
                </div>
              </>
            ) : (
              <>
                {coverNode}
                {focusNode}
                {dossierNode}
              </>
            )
          ) : !read.error ? (
            <p className="matter-diff-note" role="status">{isZh ? '正在读取任务书' : 'Loading Matter'}</p>
          ) : null}
        </div>
      </div>

      {matter ? (
        isComposerExpanded ? (
          <form
            className="matter-composer matter-v2-note-footer"
            data-note-expanded="true"
            onSubmit={event => { event.preventDefault(); void send(); }}
            onKeyDown={event => {
              if (event.key === 'Escape' && !draft.trim() && !quote && !composition.keyDown(event.nativeEvent)) {
                event.preventDefault();
                event.stopPropagation();
                setNoteExpanded(false);
              }
            }}
          >
            {quote ? (
              <p className="matter-composer-quote">
                <span>#{quote.seq} {quote.body}</span>
                <button
                  type="button"
                  className="matter-text-button"
                  onClick={() => setQuote(null)}
                  aria-label={isZh ? '移除引用' : 'Remove quote'}
                >
                  <PeerIcon name="close" size={12} />
                </button>
              </p>
            ) : null}
            <div className="matter-v2-note-expanded">
              <textarea
                id={`matter-input-${matterId}`}
                className="matter-v2-note-textarea"
                ref={textarea}
                autoFocus
                rows={2}
                maxLength={12000}
                value={draft}
                aria-label={mode === 'comment'
                  ? (isZh ? '静默备注 · 仅记录在本任务书时间轴' : 'Silent note · recorded in this matter timeline')
                  : (isZh ? `发给 ${host} · 任务书 #${matter.number}` : `Message ${host} · Matter #${matter.number}`)}
                placeholder={mode === 'comment'
                  ? (isZh ? '给这项任务补充备注或说明…' : 'Add a note for this matter…')
                  : (isZh ? `给 ${host} 补充推进说明…` : `Send a follow-up to ${host}…`)}
                onChange={event => setDraft(event.target.value)}
                onCompositionStart={event => composition.start(event.currentTarget)}
                onCompositionEnd={event => composition.end(event.currentTarget)}
                onKeyUp={event => composition.keyUp(event.nativeEvent)}
                onKeyDown={event => {
                  if (event.key === 'Escape' && !draft.trim() && !quote) {
                    event.preventDefault();
                    event.stopPropagation();
                    setNoteExpanded(false);
                    return;
                  }
                  if (event.key !== 'Enter' || event.shiftKey || composition.keyDown(event.nativeEvent)) return;
                  event.preventDefault();
                  void send();
                }}
              />
              <div className="matter-v2-note-bar">
                <span className="matter-v2-note-hint">
                  {mode === 'comment'
                    ? (isZh ? '仅记录在本任务书时间轴' : 'Recorded on this matter timeline')
                    : (isZh ? `发给 ${host} · 仅作用于本任务书` : `To ${host} · this matter only`)}
                </span>
                <div className="matter-v2-note-actions">
                  <button
                    className="matter-v2-note-mode"
                    type="button"
                    aria-pressed={mode === 'message'}
                    onClick={() => setMode(current => (current === 'comment' ? 'message' : 'comment'))}
                  >
                    {mode === 'comment' ? (isZh ? '发给机器人' : 'Message Bot') : (isZh ? '静默备注' : 'Silent note')}
                  </button>
                  <button
                    className="matter-v2-note-collapse"
                    type="button"
                    onClick={() => {
                      setDraft('');
                      setQuote(null);
                      setNoteExpanded(false);
                    }}
                  >
                    {isZh ? '收起' : 'Collapse'}
                  </button>
                  <button
                    className="matter-v2-note-send"
                    type="submit"
                    aria-label={isZh ? '发送备注' : 'Send note'}
                    disabled={busy || !draft.trim() || actions?.[mode === 'message' ? 'send' : 'comment'] === false}
                  >
                    <PeerIcon name="arrowUp" size={13} />
                  </button>
                </div>
              </div>
            </div>
            {error ? (
              <p className="matter-error" role="alert">
                {error === 'RERUN_FAILED'
                  ? (isZh ? '未能提交重新执行，请重试。' : 'Could not queue the run. Try again.')
                  : (isZh ? '输入已保留，可以刷新后重试' : 'Draft kept. Refresh and retry.')}
              </p>
            ) : null}
          </form>
        ) : (
          <div className="matter-composer matter-v2-note-footer" data-note-expanded="false">
            <button
              type="button"
              className="matter-v2-note-trigger"
              data-matter-note-trigger
              onClick={() => openNoteComposerWithDraft('comment')}
            >
              <span className="matter-v2-note-trigger-left">
                <PeerIcon name="pencil" size={12} />
                <span>{isZh ? '补充备注或说明…' : 'Add a note or follow-up…'}</span>
              </span>
              <span className="matter-v2-note-trigger-tag">{isZh ? '静默备注' : 'Silent note'}</span>
            </button>
            {error ? (
              <p className="matter-error" role="alert">
                {error === 'RERUN_FAILED'
                  ? (isZh ? '未能提交重新执行，请重试。' : 'Could not queue the run. Try again.')
                  : (isZh ? '操作未完成，请重试。' : 'Action incomplete. Please retry.')}
              </p>
            ) : null}
          </div>
        )
      ) : null}
    </main>
  );
}

function MatterRevisionDrawer({ workspaceId, matterId, revision, isZh, owner, busy, onClose, onAccepted }: {
  workspaceId: string;
  matterId: string;
  revision: number;
  isZh: boolean;
  owner: boolean;
  busy: boolean;
  onClose: () => void;
  onAccepted: () => void;
}) {
  const [body, setBody] = useState('');
  const [note, setNote] = useState('');
  const operation = useRef(revisionOperationId());
  const expected = useRef(revision);
  async function submit() {
    const text = body.trim();
    if (!text) return;
    const draft = { body: text, mustFix: [] as string[], operationId: operation.current, expectedRevision: expected.current };
    const result = await submitMatterRevision(async current => clientApi.projectMatter({
      method: 'request_revision',
      workspaceId,
      matterId,
      expectedRevision: current.expectedRevision,
      body: current.body,
      mustFix: current.mustFix,
      operationId: current.operationId,
    }), draft);
    if (result.status === 'accepted') {
      setBody('');
      operation.current = revisionOperationId();
      onAccepted();
      onClose();
      return;
    }
    if (result.status === 'conflict' && typeof result.revision === 'number') expected.current = result.revision;
    setNote(result.status === 'conflict' ? (isZh ? '任务书已更新，请再发送一次。' : 'The Matter changed. Send it again.') : result.code);
  }
  return (
    <form className="matter-revision-drawer" onSubmit={event => { event.preventDefault(); void submit(); }}>
      <textarea
        value={body}
        maxLength={8000}
        aria-label={isZh ? '修改意见' : 'Revision note'}
        placeholder={owner
          ? (isZh ? '写下需要改的地方，提交后主持机器人会继续修改…' : 'Describe what should change…')
          : (isZh ? '如你也想插手提改动意见，直接输入并发送，原执行引擎会在同一工作树继续改…' : 'Add a note and the same engine will keep working in this tree…')}
        onChange={event => setBody(event.target.value)}
      />
      <div className="matter-revision-actions">
        <button type="button" className="matter-btn-quiet" onClick={onClose}>{isZh ? '收起' : 'Close'}</button>
        <button type="submit" className="matter-btn-primary" disabled={busy || !body.trim()}>
          {owner ? (isZh ? '发回修改' : 'Send back') : (isZh ? '发送修改意见' : 'Send note')}
        </button>
      </div>
      {note ? <p role="status">{note}</p> : null}
    </form>
  );
}

function MatterStatusConfirm({ kind, number, live, isZh, busy, onConfirm, onDismiss }: {
  kind: 'reopen' | 'cancel';
  number: number;
  live: boolean;
  isZh: boolean;
  busy: boolean;
  onConfirm: () => void;
  onDismiss: () => void;
}) {
  const copy = kind === 'cancel'
    ? matterCancelConfirmCopy(number, live, isZh)
    : { title: isZh ? `确认重开任务书 #${number}？` : `Reopen matter #${number}?`, detail: isZh ? '无需填写理由' : 'No reason is required.' };
  return (
    <div className="matter-status-confirm" role="group" aria-label={copy.title}>
      <div>
        <p>{copy.title}</p>
        <small>{copy.detail}</small>
      </div>
      <div className="matter-status-confirm-actions">
        <button type="button" className="matter-status-confirm-back" disabled={busy} onClick={onDismiss}>
          {isZh ? '返回' : 'Back'}
        </button>
        <button type="button" className="matter-status-confirm-go" disabled={busy} onClick={onConfirm}>
          {kind === 'cancel' ? (isZh ? '确认取消' : 'Confirm cancel') : (isZh ? '确认重开' : 'Confirm reopen')}
        </button>
      </div>
    </div>
  );
}
