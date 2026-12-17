import { LegacyOrigin } from '../conversation/ProjectionHistory';
import { matterWaitReason } from './collaboration';
import { MatterWaitLinks } from './MatterWaitLinks';
import { DecisionGateView, MatterAttentionStrip } from './DecisionGateCard';
import { MatterEvidence, matterEvidenceTask, type OpenMatterEvidence } from './MatterEvidence';
import { filterHumanTimelineEvidenceRefs } from './timelineEvidence';
import { DirectToolApprovalCards } from '../conversation/DirectToolApprovalCards';
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { projectInputWasReceived, type AvailableAction, type ExecutionEvidenceFact, type Matter, type MatterActivity, type MatterPresentationV1, type MatterRun, type WorktreeFacts } from '@peer-agent/protocol';
import { useProjection } from '../state/useBotProjection';
import { Finalization } from './Finalization';
import { MarkdownMessage } from '../../chat/components/markdown/MarkdownMessage';
import { formatDuration } from '../state/taskExecutionDuration';
import { clientApi } from '../../clientApi';
import { subscribeVisibleClock } from '../../app/state/visibleClock';
import { useCompositionGuard } from '../../app/hooks/useCompositionGuard';
import { MatterObjects } from './MatterObjects';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import { BotInputDeliveryControl } from '../conversation/BotRecoveryControl';
import { useLiveToolReveal } from '../conversation/useLiveToolReveal';
import { isActivityRunning } from '../state/botActivityState';
import { suppressExecutionFailureBanner } from '../state/deliveryBanner';
import type { BotWorkIndex } from '../state/botWorkState';
import { activityToolProgress, replyActivityLabel } from '../state/replyActivityLabel';
import { traceDuration } from '../state/replyTraceState';
import { MatterTime, matterRunStatusLabel } from './MatterPrimitives';
import { createMatterOperationIds, matterDisplayTitle, matterRunKey, resolveReviewStartedAt, type useMatterDetail } from './matterState';
import { deriveMatterDisplayState, isActiveMatterStatus, isActiveReviewPhase, latestMatterRunFailure, matterPresentation, presentationPhaseToDisplay } from '../state/matterDisplayState';
import {
  matterCancelConfirmCopy,
  matterCancelReason,
  matterForceCloseReason,
  matterHasLiveRun,
  revisionOperationId,
  submitMatterRevision,
  type DossierTab,
  type TimelineMessageHint,
} from './collaboration';

import { matterFailureCopy } from '../state/matterFailurePresentation';
import { MatterDossier } from './MatterDossier';
import { MatterLedgerControls } from './MatterLedgerControls';
import { MatterLedgerDecision, matterLedgerDecisions } from './MatterLedgerDecision';

type MatterDetailRead = ReturnType<typeof useMatterDetail>;
type DecisionAnswer = { optionId: string; text?: never } | { optionId?: never; text: string };

function references(activity: MatterActivity): string[] {
  const value = activity.payload?.evidenceRefs;
  return Array.isArray(value) ? filterHumanTimelineEvidenceRefs(value.filter((ref): ref is string => typeof ref === 'string')) : [];
}

function calloutRunLabel(run: MatterRun, totalRuns: number, delivered: boolean, i18n: I18nRuntime): string {
  const index = Math.max(1, totalRuns);
  const base = i18n.t('projectAgent.matterFailure.runLabel', { number: index });
  if (delivered) {
    const status = matterRunStatusLabel(run.hostStatus ?? run.state, i18n);
    return `${base} · ${status}`;
  }
  const isolation = run.git?.isolation ?? run.deliveryBinding?.effectiveIsolation;
  if (isolation === 'worktree') return `${base} · worktree`;
  const status = matterRunStatusLabel(run.hostStatus ?? run.state, i18n);
  return status ? `${base} · ${status}` : base;
}

function runFoldSummary(runs: readonly MatterRun[], matter: Matter, isZh: boolean): string {
  const runsPart = isZh ? `${runs.length} 次执行` : `${runs.length} ${runs.length === 1 ? 'run' : 'runs'}`;
  const linksCount = matter.externalLinks?.length ?? 0;
  if (linksCount > 0) {
    const linksPart = isZh ? `${linksCount} 外链` : `${linksCount} ${linksCount === 1 ? 'link' : 'links'}`;
    return `${runsPart} · ${linksPart}`;
  }
  const isolation = runs[0]?.git?.isolation ?? runs[0]?.deliveryBinding?.effectiveIsolation;
  if (isolation === 'worktree') return `${runsPart} · worktree`;
  return runsPart;
}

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

export function MatterDetailView({ workspaceId, matterId, focusDecision, focusRequest, dossier, diffPath, read, hidden, workIndex, i18n, isZh, botName, onOrigin, onRun, onEvidence, onOpenPermissions, askCancelRef, replyTarget }: {
  replyTarget?: { id: string };
  workspaceId: string; matterId: string; focusDecision?: boolean; focusRequest?: object;
  dossier?: DossierTab; diffPath?: string;
  read: MatterDetailRead; hidden: boolean;
  workIndex: BotWorkIndex; i18n: I18nRuntime; isZh: boolean; botName?: string;
  onOrigin?: (messageId: string, groupId?: string) => void;
  onRun: (run: MatterRun) => void; onEvidence: OpenMatterEvidence;
  onOpenPermissions?: () => void;
  askCancelRef?: { current: (() => void) | null };
}) {
  const detail = read.value;
  const projection = useProjection();
  const projected = projection?.snapshot?.items.find(m => m.matterId === matterId);
  const matter = detail?.matter;
  const authoritativePresentation = projected?.presentation ?? matter?.presentation;
  const [dossierOverride, setDossierOverride] = useState<DossierTab | undefined>(dossier);
  useEffect(() => { setDossierOverride(dossier); }, [dossier, matterId]);
  const scroll = useRef<HTMLDivElement>(null);
  const focusRestore = useRef<{ run: string; top: number } | null>(null);
  const composition = useCompositionGuard();
  const textarea = useRef<HTMLTextAreaElement>(null);
  const [draft, setDraft] = useState('');
  const [mode, setMode] = useState<'message' | 'comment' | 'decision'>('message');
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
  const [retryBusy, setRetryBusy] = useState(false);
  const rerunOperation = useRef(createMatterOperationIds());
  const [queued, setQueued] = useState<string>();
  const receivedRun = useRef<string | undefined>(undefined);
  const run = detail?.runs[0];
  const activeRunId = matter && 'activeRunId' in matter ? matter.activeRunId : null;
  const generation = JSON.stringify([workspaceId, matterId, matter?.status, activeRunId, run?.sessionId, run?.followUpEpoch, run?.state]);
  const rerunQueued = queued === generation || read.messages.some(message => message.pending)
    || read.pendingInputs?.some(item => item.threadTarget.kind === 'matter' && item.threadTarget.matterId === matterId);
  const finalizing = projection ? projected?.finalization.status === 'running' : retryBusy || run?.finalizationState?.kind === 'queued' || run?.finalizationState?.kind === 'running';
  const recoverable = projection ? projection.actions.some(a => a.kind === 'retry_finalization' && projected?.actionIds.includes(a.actionId))
    : run?.finalizationState?.kind === 'exhausted';
  useEffect(() => {
    if (queued && queued !== generation) {
      receivedRun.current = undefined;
      setQueued(undefined);
      rerunOperation.current.clear();
    }
  }, [generation, queued]);
  const decision = matter?.needsYouDecision?.answerReceiptId ? null : matter?.needsYouDecision;
  const decisionRows = matterLedgerDecisions(detail?.activities ?? [], matter?.needsYouDecision);
  const activeMode = mode === 'decision' && !decision ? 'message' : mode;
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
      const action = scroll.current?.querySelector<HTMLButtonElement>('[data-matter-action]');
      if (action && focusedRequest.current !== action.dataset.matterAction) {
        focusedRequest.current = action.dataset.matterAction;
        action.scrollIntoView({ block: 'nearest' });
        action.focus({ preventScroll: true });
      }
    }
  }, [hidden, focusDecision, focusRequest, decision, matter, detail?.runs]);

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

  async function send(answer?: DecisionAnswer) {
    if (!matter || submitLock.current || (!answer && composition.active())) return;
    if (!answer && mode === 'decision' && !decision) {
      setMode('message');
      return;
    }
    const text = draft.trim();
    if (!answer && !text) return;
    submitLock.current = true;
    setBusy(true); setError('');
    const request = decision && (answer || mode === 'decision')
      ? { requestId: decision.requestId, decisionRevision: decision.coordinationRevision, ...(answer ?? { text }) }
      : null;
    const submitted = request ? { answer: request, revision: matter.revision }
      : { text, mode, quote: quote?.seq };
    const operationId = operation.current.for(submitted);
    try {
      const result = request
        ? await clientApi.projectMatter({ method: 'answer_decision', workspaceId, matterId, operationId,
          revision: matter.revision, briefRevision: matter.briefRevision, answer: request })
        : mode === 'comment' ? await clientApi.projectMatter({ method: 'comment', workspaceId, matterId, operationId, body: text })
        : await clientApi.projectAgentSubmitInput({ workspaceId, matterId, inputId: operationId, text: quote
          ? `> #${quote.seq} ${quote.body.replaceAll('\n', '\n> ')}\n\n${text}` : text, surface: 'desktop' });
      const received = request || mode === 'comment' ? result.ok : projectInputWasReceived(result, workspaceId, operationId);
      if (!received) {
        setError('code' in result && result.code ? result.code : 'MATTER_UNAVAILABLE');
        return;
      }
      operation.current.clear();
      if (!answer) {
        setDraft(current => current.trim() === text ? '' : current);
        setQuote(current => current?.seq === quote?.seq ? null : current);
      }
      await read.reload();
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
  }

  async function changeStatus() {
    if (!matter || !change || submitLock.current) return;
    const reason = change === 'cancel' ? matterCancelReason('', isZh) : (isZh ? '用户手动重开' : 'Reopened by user');
    const payload = { method: change, workspaceId, matterId, revision: matter.revision, reason };
    submitLock.current = true;
    setBusy(true); setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: lifecycle.current.for(payload) });
      if (!result.ok) { setError(result.code); return; }
      lifecycle.current.clear();
      setChange(null);
      await Promise.all([read.reload(), projection?.refresh()]);
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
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
    setBusy(true); setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: lifecycle.current.for(payload) });
      if (!result.ok) { setError(result.code); return; }
      lifecycle.current.clear();
      setChange(null);
      await Promise.all([read.reload(), projection?.refresh()]);
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
  }

  const target = matter ? matterDisplayTitle(matter) : null;
  const messages = useMemo<ReadonlyMap<string, TimelineMessageHint>>(
    () => new Map(read.messages.map(message => [message.id, { content: message.content, turnId: message.turnId }])),
    [read.messages],
  );
  const [showEarlierDecisions, setShowEarlierDecisions] = useState(false);
  const latestDecision = decisionRows.at(-1)?.[0];
  const actions = matter?.actions;
  const presented = matter
    ? matterPresentation({
      ...matter,
      runs: detail?.runs ?? [],
      ...(authoritativePresentation ? { presentation: authoritativePresentation } : {}),
    })
    : null;
  const parentWait = presented?.hintKey === 'projectAgent.workPanel.lifecycle.wait.parent_bot'
    ? i18n.t('projectAgent.workPanel.lifecycle.workerQuestion') : undefined;
  const botReview = projection ? projection.actions.some(a => a.kind === 'candidate_review' && projected?.actionIds.includes(a.actionId))
    : presented?.display === 'review';
  const reviewPhase = presented?.reviewPhase;
  const isReviewActive = isActiveReviewPhase(reviewPhase);
  const isReviewFailed = reviewPhase === 'review_failed';
  const hasFinalizationNotice = run?.finalizationState && run.finalizationState.kind !== 'superseded'
    && (isReviewFailed || isReviewActive || !reviewPhase || reviewPhase === 'awaiting_review');
  const showReviewCallout = Boolean(!projection && !hasFinalizationNotice && presented && (botReview || (presented.display === 'running' && isReviewActive)));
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
  const delivered = presented?.display === 'delivered';
  const failedRun = matter ? latestMatterRunFailure(matter, detail?.runs ?? []) : undefined;
  const stalled = !projection && (Boolean(failedRun) || ((detail?.runs.length ?? 0) === 0
    && (presented?.display === 'blocked' || presented?.display === 'verification_failed' || presented?.display === 'idle')));
  const authoritativeTerminal = authoritativePresentation?.phase === 'cancelled' || authoritativePresentation?.phase === 'done';
  const canCancel = Boolean(matter && !authoritativeTerminal && (actions?.cancel ?? (matter.status !== 'cancelled' && !matter.cancelSettling)));
  useEffect(() => {
    if (!askCancelRef) return undefined;
    askCancelRef.current = canCancel ? () => setChange(current => current === 'cancel' ? null : 'cancel') : null;
    return () => { askCancelRef.current = null; };
  }, [askCancelRef, canCancel]);
  const statusAction = matter && (actions?.reopen ?? matter.status === 'delivered') ? 'reopen'
    : canCancel && !botReview && !ownerWait ? 'cancel' : null;
  async function closeNow() {
    if (!matter || submitLock.current) return;
    submitLock.current = true;
    setBusy(true);
    setError('');
    try {
      const preview = await clientApi.projectMatter({ method: 'close_preview', workspaceId, matterId });
      if (!preview.ok) { setError(preview.code); return; }
      const blockers = preview.closingBlockers ?? [];
      const version = { workspaceId, matterId, revision: preview.revision, briefRevision: preview.briefRevision, operationId: crypto.randomUUID() };
      const result = blockers.length
        ? await clientApi.projectMatter({ ...version, method: 'force_close', forceReason: matterForceCloseReason('', isZh) })
        : await clientApi.projectMatter({ ...version, method: 'close' });
      if (!result.ok) { setError(result.code); return; }
      setRevisionOpen(false);
      await read.reload();
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
  }
  async function rerun() {
    if (!matter || submitLock.current || rerunQueued || receivedRun.current === generation || finalizing) return;
    submitLock.current = true;
    setBusy(true);
    setError('');
    const inputId = rerunOperation.current.for(generation);
    try {
      const result = await clientApi.projectAgentSubmitInput({
        workspaceId, matterId, inputId, surface: 'desktop',
        text: i18n.t('projectAgent.matterDetail.runAgainPrompt'),
      });
      if (!projectInputWasReceived(result, workspaceId, inputId)) throw Error();
      receivedRun.current = generation;
      setQueued(generation);
      void read.reload();
    } catch { setError('RERUN_FAILED'); }
    finally { submitLock.current = false; setBusy(false); }
  }
  async function confirm() {
    if (!matter || !awaitingConfirmation || submitLock.current) return;
    submitLock.current = true;
    setBusy(true);
    setError('');
    const run = detail?.runs[0];
    const inputId = confirmation.current.for({
      matterId, sessionId: run?.sessionId, epoch: run?.followUpEpoch,
      version: projected?.version ?? matter.revision,
    });
    try {
      const result = await clientApi.projectAgentSubmitInput({
        workspaceId, matterId, inputId, surface: 'desktop',
        text: i18n.t('projectAgent.matterReview.confirmPrompt'),
      });
      if (!projectInputWasReceived(result, workspaceId, inputId)) {
        setError('code' in result && result.code ? result.code : 'MATTER_UNAVAILABLE');
        return;
      }
      await read.reload();
    } catch { setError('MATTER_UNAVAILABLE'); }
    finally { submitLock.current = false; setBusy(false); }
  }
  const refresh = () => { setError(''); void read.reload(); };
  const copy = error === 'RERUN_FAILED' ? null : error || read.error;
  const deliveryCandidate = matter?.delivery?.review?.candidate;
  const deliveryTask = deliveryCandidate && 'sessionId' in deliveryCandidate
    ? matterEvidenceTask((detail?.runs ?? []).find(run =>
      run.sessionId === deliveryCandidate.sessionId && run.followUpEpoch === deliveryCandidate.followUpEpoch))
    : undefined;
  const latestRun = detail?.runs[0];
  const liveActivity = isReviewActive && isActivityRunning(read.activity ?? null) ? (read.activity ?? undefined) : undefined;
  const showLiveTool = useLiveToolReveal(liveActivity);
  const liveReviewAction = useMemo(() => {
    if (!liveActivity) return null;
    const base = replyActivityLabel(liveActivity, i18n, { showActiveTool: showLiveTool, includeProgress: true });
    if (!base) return null;
    const { failures } = activityToolProgress(liveActivity);
    return failures > 0 ? `${base} · ${i18n.t('projectAgent.trace.issuesCount', { count: failures })}` : base;
  }, [liveActivity, i18n, showLiveTool]);
  const reviewStartedAt = showReviewCallout && isReviewActive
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
  const reviewLiveFallback = reviewPhase === 'verifying'
    ? i18n.t('projectAgent.matterReview.verifyingHint')
    : reviewPhase === 'submitting'
      ? i18n.t('projectAgent.matterReview.submittingHint')
      : i18n.t('projectAgent.matterReview.reviewingFallback', { host });
  const failureCopy = matterFailureCopy(i18n, failedRun, presented?.display, 'detail', authoritativePresentation);
  const locale: 'zh' | 'en' = isZh ? 'zh' : 'en';
  function handlePresentationAction(action: AvailableAction) {
    if (!action.enabled) return;
    switch (action.kind) {
      case 'inspect_dirty_worktree':
      case 'merge_worktree':
        setDossierOverride('diff');
        return;
      case 'ask_worker_commit':
        setMode('message');
        setDraft(isZh
          ? '请检查托管工作树里的未提交改动，确认无误后补做一次干净的 Git commit，再回报最新提交。'
          : 'Please review the uncommitted changes in the managed worktree, create a clean Git commit, and report back.');
        textarea.current?.focus({ preventScroll: true });
        return;
      case 'discard_worktree':
        setMode('message');
        setDraft(isZh
          ? '请丢弃托管工作树里的未提交改动并恢复干净状态。'
          : 'Please discard the uncommitted changes in the managed worktree and restore a clean state.');
        textarea.current?.focus({ preventScroll: true });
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
          void reconcileAndClose(action.label[locale]);
        } else {
          void read.reload();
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

  return <main className="matter-detail" hidden={hidden} aria-label={target ?? i18n.t('projectAgent.matterDetail.label')}>
    {matter && change ? <MatterStatusConfirm kind={change} number={matter.number} live={matterHasLiveRun(detail?.runs ?? [])} isZh={isZh} busy={busy} onConfirm={() => void changeStatus()} onDismiss={() => setChange(null)} /> : null}
    <div ref={scroll} className="matter-detail-scroll">
      <div className="matter-detail-body">
        {copy ? <div className="matter-feedback" role="status">
          <span>{i18n.t('projectAgent.matterDetail.operationIncomplete')} ({copy})</span>
          <button className="matter-ghost" type="button" onClick={refresh}>{i18n.t('projectAgent.matterDetail.refresh')}</button>
        </div> : null}
        {detail && matter ? <>
          <MatterCover
            matter={matter}
            runs={detail.runs}
            botName={host}
            isZh={isZh}
            i18n={i18n}
            onOrigin={onOrigin}
            criteriaDefaultOpen
            action={botReview ? <span className="matter-ledger-review-actions">
              {awaitingConfirmation ? <button type="button" className="matter-ledger-cancel" disabled={busy}
                data-matter-action="confirm" onClick={() => void confirm()}>{i18n.t('projectAgent.matterReview.confirm')}</button> : null}
              <button type="button" className="matter-ledger-cancel" aria-expanded={revisionOpen} disabled={busy}
                onClick={() => setRevisionOpen(open => !open)}>{i18n.t('projectAgent.matterDetail.addRevision')}</button>
            </span>
              : statusAction === 'cancel' ? <button type="button" className="matter-ledger-cancel" aria-label={i18n.t('projectAgent.matterDetail.cancelMatter')} aria-expanded={change === 'cancel'} disabled={busy}
                onClick={() => setChange(current => current === 'cancel' ? null : 'cancel')}>
                {i18n.t('projectAgent.matterDetail.cancel')}
              </button>
              : statusAction === 'reopen' ? <button type="button" className="matter-ledger-cancel" disabled={busy}
                onClick={() => setChange('reopen')}>{i18n.t('projectAgent.matterDetail.reopen')}</button> : null}
            createdAt={detail.activities.find(item => item.kind === 'created')?.createdAt}
            notice={<>
              {authoritativePresentation && (
                <MatterPresentationSummary
                  presentation={authoritativePresentation}
                  locale={locale}
                  summary={projected?.finalization.summary ?? matter.delivery?.summary}
                  evidenceFacts={matter.evidenceFacts}
                  worktreeFacts={matter.worktreeFacts}
                  evidenceRefs={delivered ? matter.delivery?.evidenceRefs : undefined}
                  workspaceId={workspaceId}
                  matterId={matter.matterId}
                  deliveryTask={deliveryTask}
                  latestRun={latestRun}
                  totalRuns={detail.runs.length}
                  delivered={delivered}
                  matterStatus={matter.status}
                  legacyCompat={Boolean(matter.legacyCompat)}
                  busy={busy || Boolean(projection?.busy)}
                  i18n={i18n}
                  onAction={handlePresentationAction}
                  onEvidence={onEvidence}
                  onRun={onRun}
                />
              )}
              {run?.finalizationState && <Finalization key={JSON.stringify([matterId, run.sessionId, run.followUpEpoch, run.resultRevision])}
                workspaceId={workspaceId} matterId={matterId} run={run} zh={isZh} presentation={authoritativePresentation}
                omitPresentationDetail={Boolean(authoritativePresentation)} refresh={refresh}
                onReply={id => setReply({ id })} onBusy={setRetryBusy} rerunQueued={rerunQueued} disabled={busy} />}
              {revisionOpen && (botReview || ownerWait) ? <MatterRevisionDrawer workspaceId={workspaceId} matterId={matterId} revision={matter.revision} isZh={isZh} owner={ownerWait} busy={busy} onClose={() => setRevisionOpen(false)} onAccepted={refresh} /> : null}
              {showReviewCallout && presented ? <div
                className={`matter-callout-card is-review${isReviewFailed ? ' is-review-failed' : ''}`}
                data-review-phase={reviewPhase ?? 'awaiting_review'}
                data-active={isReviewActive ? 'true' : undefined}
                role={isReviewFailed ? 'alert' : undefined}
              >
                <div className="matter-callout-copy">
                  <div className="matter-callout-head">
                    <strong className="matter-callout-title">
                      {isReviewActive
                        ? <span className="matter-review-pulse" aria-hidden="true" />
                        : <PeerIcon name={isReviewFailed ? 'warning' : 'clock'} size={14} />}
                      <span>{
                        reviewPhase === 'reviewing' ? i18n.t('projectAgent.matterDetail.hostReviewTitle', { host }) : i18n.t(presented.labelKey)
                      }</span>
                    </strong>
                    {reviewElapsed ? <span className="matter-review-elapsed"
                      title={i18n.t('projectAgent.matterReview.elapsed', { duration: reviewElapsed })}
                      aria-label={i18n.t('projectAgent.matterReview.elapsed', { duration: reviewElapsed })}>
                      {reviewElapsed}
                    </span> : null}
                  </div>
                  {isReviewActive ? <div className="matter-review-live"
                    data-live-source={liveReviewAction ? 'activity' : 'phase'}
                    role="status"
                    aria-label={i18n.t('projectAgent.matterReview.liveProgressLabel')}>
                    <span className="matter-review-live-text">{liveReviewAction ?? reviewLiveFallback}</span>
                  </div> : null}
                  {awaitingConfirmation ? <span className="matter-callout-desc">{i18n.t('projectAgent.matterReview.confirmHint', { host })}</span>
                    : reviewPhase === 'reviewing' ? <span className="matter-callout-desc">{i18n.t('projectAgent.matterDetail.hostReviewDescription')}</span>
                    : isReviewFailed ? <span className="matter-callout-desc">{i18n.t('projectAgent.matterReview.failedDescription', { host })}</span>
                    : !reviewPhase || reviewPhase === 'awaiting_review' ? <span className="matter-callout-desc">{i18n.t('projectAgent.matterReview.waitHint', { host })}</span>
                    : null}
                  {matter.candidateReview?.leadSummary ? <span className="matter-callout-desc">{matter.candidateReview.leadSummary}</span> : null}
                  {isReviewFailed && matter.candidateReview?.reasonCode
                    ? <span className="matter-callout-desc matter-review-reason">{i18n.t('projectAgent.matterReview.failedReason', { code: isZh ? '请检查模型连接后重试' : 'Check the model connection' })}</span> : null}
                </div>
              </div> : null}
              {ownerWait ? <div className="matter-callout-card is-owner">
                <div className="matter-callout-copy">
                  <strong className="matter-callout-title"><PeerIcon name="warning" size={14} /><span>{i18n.t('projectAgent.matterDetail.ownerConfirmTitle', { host })}</span></strong>
                  <span className="matter-callout-desc">{matterWaitReason(matter.waitingOn?.reason || matter.waiting?.reason || i18n.t('projectAgent.matterDetail.ownerConfirmDescription'), isZh)}</span>
                </div>
                <div className="matter-role-actions">
                  <button type="button" className="matter-role-go" disabled={busy} onClick={() => void closeNow()}>
                    <PeerIcon name="check" size={13} />{i18n.t('projectAgent.matterDetail.ownerConfirm')}
                  </button>
                  <button type="button" className="matter-ledger-cancel" disabled={busy} onClick={() => setRevisionOpen(open => !open)}>
                    {i18n.t('projectAgent.matterDetail.sendBack')}
                  </button>
                </div>
              </div> : null}
              {stalled ? <div className="matter-callout-card is-stalled">
                <div className="matter-callout-top">
                  <div className="matter-callout-copy">
                    <strong className="matter-callout-title"><PeerIcon name="warning" size={14} /><span>{failureCopy.title}</span></strong>
                    <span className="matter-callout-desc">{failureCopy.reason}</span>
                    {recoverable && <span>{isZh ? '重新执行会开启新一轮执行，替代现有结果。' : 'Running again replaces this result.'}</span>}
                  </div>
                  <button type="button" className={recoverable ? 'matter-ledger-cancel' : 'matter-role-go'}
                    disabled={busy || rerunQueued || finalizing} onClick={() => void rerun()}>
                    {rerunQueued ? (isZh ? '已排队，等待启动…' : 'Queued, waiting to start…')
                      : i18n.t(latestRun ? 'projectAgent.matterFailure.runAgain' : 'projectAgent.matterFailure.startRun')}
                  </button>
                </div>
                {latestRun ? <button type="button" className="matter-callout-sublink" onClick={() => onRun(latestRun)}>
                  <span>{calloutRunLabel(latestRun, detail.runs.length, false, i18n)}</span>
                  <span>{i18n.t('projectAgent.matterFailure.openRun')}<PeerIcon name="chevronRight" size={12} /></span>
                </button> : null}
              </div> : null}
              {delivered && !authoritativePresentation ? <div className="matter-callout-card is-delivered">
                <div className="matter-callout-top">
                  <div className="matter-callout-copy">
                    <strong className="matter-callout-title"><PeerIcon name="check" size={14} /><span>{isZh ? '已验收并完成交付' : 'Verified and delivered'}</span></strong>
                    <div className="projection-summary">
                      <MarkdownMessage content={matter.delivery?.summary || (isZh ? '交付报告已就绪。' : 'Delivery report is ready.')} />
                    </div>
                  </div>
                </div>
                {matter.delivery?.evidenceRefs?.length ? <MatterEvidence i18n={i18n} owner={isZh ? '交付快照' : 'Delivery snapshot'} refs={matter.delivery.evidenceRefs}
                  onOpen={ref => onEvidence(ref, undefined, deliveryTask)} context={{ workspaceId, matterId: matter.matterId, task: deliveryTask }} /> : null}
                {latestRun ? <button type="button" className="matter-callout-sublink" onClick={() => onRun(latestRun)}>
                  <span>{calloutRunLabel(latestRun, detail.runs.length, true, i18n)}</span>
                  <span>{i18n.t('projectAgent.matterFailure.openRun')}<PeerIcon name="chevronRight" size={12} /></span>
                </button> : null}
              </div> : null}
            </>}
            afterCriteria={<>
              <section className="matter-ledger-section">
                {decisionRows.map(([id, card]) => (id === decision?.requestId || id === latestDecision || showEarlierDecisions) &&
                  <MatterLedgerDecision key={id} card={card} isZh={isZh} disabled={busy || actions?.answer === false}
                    anchor={id === decision?.requestId ? decisionCard : undefined}
                    onOption={optionId => void send({ optionId })}
                    onFreeText={() => { setMode('decision'); textarea.current?.focus({ preventScroll: true }); }} />)}
                {decisionRows.length > (decision && decision.requestId !== latestDecision ? 2 : 1) && <button type="button"
                  className="matter-text-button" aria-expanded={showEarlierDecisions} onClick={() => setShowEarlierDecisions(value => !value)}>
                  {showEarlierDecisions ? (isZh ? '收起较早的决定' : 'Hide earlier decisions') : (isZh ? '查看较早的决定' : 'Show earlier decisions')}
                </button>}
                <MatterStateDetails parentWait={parentWait} workspaceId={workspaceId} matter={matter} runs={detail.runs} i18n={i18n} error={error}
                  omitCurrentDelivery={delivered}
                  onEvidence={onEvidence} onRecovery={() => { setMode('message'); textarea.current?.focus({ preventScroll: true }); }} />
                {!hidden && <DirectToolApprovalCards workspaceId={workspaceId} conversationId={matterId} i18n={i18n} />}
                <BotInputDeliveryControl workspaceId={workspaceId} matterId={matterId}
                  blocker={suppressExecutionFailureBanner(read.deliveryBlocker, read.messages) ? null : read.deliveryBlocker ?? null}
                  i18n={i18n} reload={() => void read.reload()} />
                {read.pendingInputsErrorCode && <p role="status">{i18n.t('projectAgent.delivery.queueUnavailable')}</p>}
              </section>
              <MatterDossier
                replyTarget={hidden ? undefined : reply}
                workspaceId={workspaceId}
                matter={matter}
                isZh={isZh}
                i18n={i18n}
                botName={host}
                hideRevision={botReview || ownerWait}
                dossier={dossierOverride}
                diffPath={diffPath}
                onRefresh={refresh}
                activities={detail.activities}
                runs={detail.runs}
                messages={messages}
                onRun={onRun}
                onEvidence={onEvidence}
                onQuote={activity => { setQuote(activity); setMode('message'); textarea.current?.focus({ preventScroll: true }); }}
                hasMoreActivities={detail.nextActivitySeq !== null}
                onLoadMoreActivities={() => void read.loadActivities()}
                threadError={read.threadError}
                hasPendingMessage={read.messages.some(message => message.pending)}
              />
            </>}
          />
          <div className="matter-frost-card">
            <details className="matter-fold matter-card-fold matter-ledger-links">
              <summary>
                <span className="matter-fold-label">
                  <PeerIcon name="chevronRight" size={13} />
                  <span>{isZh ? '执行信息与外链' : 'Run details and links'}</span>
                </span>
                <span className="matter-fold-summary">{runFoldSummary(detail.runs, matter, isZh)}</span>
              </summary>
              <div className="matter-card-fold-body">
                <MatterLedgerControls parentWait={parentWait} key={matterId} workspaceId={workspaceId} matter={matter} runs={detail.runs}
                  zh={isZh} onRefresh={() => void read.reload()} />
                <MatterObjects reload={read.reload} activityRefs={detail.activities.flatMap(references)} workspaceId={workspaceId} matter={matter} runs={detail.runs} workIndex={workIndex}
                  onRun={run => {
                    focusRestore.current = { run: matterRunKey(run), top: scroll.current?.scrollTop ?? 0 };
                    onRun(run);
                  }} onEvidence={onEvidence} i18n={i18n} loadMore={detail.nextRunOffset !== null ? () => void read.loadRuns() : undefined} />
              </div>
            </details>
          </div>
        </> : !read.error ? <p role="status">{isZh ? '正在读取任务书' : 'Loading Matter'}</p> : null}
      </div>
    </div>
    {matter ? <form className="matter-composer" onSubmit={event => { event.preventDefault(); void send(); }}>
      {quote ? <p className="matter-composer-quote">#{quote.seq} {quote.body}<button type="button" className="matter-text-button"
        onClick={() => setQuote(null)} aria-label={isZh ? '移除引用' : 'Remove quote'}><PeerIcon name="close" size={12} /></button></p> : null}
      <div className="matter-composer-card">
        <textarea id={`matter-input-${matterId}`} className="matter-composer-field" ref={textarea} rows={1} maxLength={activeMode === 'decision' ? 2000 : 12000} value={draft}
          aria-label={activeMode === 'comment'
            ? (isZh ? '静默备注 · 仅记录在任务书' : 'Silent note · recorded in this matter')
            : activeMode === 'decision' ? (isZh ? '自由回答 · 提交你的决定' : 'Free answer · submit your decision')
            : (isZh ? `发给 ${host} · 任务书 #${matter.number}（不污染主聊天）` : `To ${host} · Matter #${matter.number} (separate from main chat)`)}
          onChange={event => setDraft(event.target.value)} onCompositionStart={event => composition.start(event.currentTarget)} onCompositionEnd={event => composition.end(event.currentTarget)}
          onKeyUp={event => composition.keyUp(event.nativeEvent)}
          onKeyDown={event => {
            if (event.key !== 'Enter' || event.shiftKey || composition.keyDown(event.nativeEvent)) return;
            event.preventDefault(); void send();
          }} placeholder={activeMode === 'comment'
            ? (isZh ? '添加备注，机器人不会收到提醒…' : 'Add a note without waking the Bot…')
            : activeMode === 'decision' ? (isZh ? '输入你的决定…' : 'Type your decision…')
            : (isZh ? '针对这项任务书继续补充说明…' : 'Add a follow-up note for this matter…')} />
        <div className="matter-composer-bar">
          <span className="matter-composer-hint">{activeMode === 'decision'
            ? (isZh ? '提交你的决定' : 'Submit your decision')
            : activeMode === 'comment'
              ? (isZh ? '备注只留在本任务书' : 'Note stays on this Matter')
              : (isZh ? '仅作用于本任务书' : 'Only this Matter')}</span>
          {activeMode !== 'decision' ? <button className="matter-composer-note" type="button" aria-pressed={activeMode === 'comment'}
            onClick={() => setMode(activeMode === 'message' ? 'comment' : 'message')}>
            {activeMode === 'message' ? (isZh ? '静默备注' : 'Silent note') : (isZh ? '发给机器人' : 'Message Bot')}
          </button> : <span />}
          <button className="matter-composer-send" type="submit" aria-label={isZh ? '发送' : 'Send'}
            disabled={busy || !draft.trim() || actions?.[activeMode === 'message' ? 'send' : activeMode === 'comment' ? 'comment' : 'answer'] === false}>
            <PeerIcon name="arrowUp" size={14} />
          </button>
        </div>
      </div>
      {error ? <p className="matter-error" role="alert">{error === 'RERUN_FAILED' ? (isZh ? '未能提交重新执行，请重试。' : 'Could not queue the run. Try again.') : isZh ? '输入已保留，可以刷新后重试' : 'Draft kept. Refresh and retry.'}</p> : null}
    </form> : null}
  </main>;
}

function MatterPresentationSummary({
  presentation,
  locale,
  summary,
  evidenceFacts,
  worktreeFacts,
  evidenceRefs,
  workspaceId,
  matterId,
  deliveryTask,
  latestRun,
  totalRuns,
  delivered,
  matterStatus,
  legacyCompat,
  busy,
  i18n,
  onAction,
  onEvidence,
  onRun,
}: {
  presentation: MatterPresentationV1;
  locale: 'zh' | 'en';
  summary?: string;
  evidenceFacts?: ExecutionEvidenceFact;
  worktreeFacts?: WorktreeFacts;
  evidenceRefs?: readonly string[];
  workspaceId: string;
  matterId: string;
  deliveryTask?: ReturnType<typeof matterEvidenceTask>;
  latestRun?: MatterRun;
  totalRuns: number;
  delivered: boolean;
  matterStatus: string;
  legacyCompat: boolean;
  busy: boolean;
  i18n: I18nRuntime;
  onAction: (action: AvailableAction) => void;
  onEvidence: OpenMatterEvidence;
  onRun: (run: MatterRun) => void;
}) {
  const isZh = locale === 'zh';
  const trimmedSummary = summary?.trim() || '';
  const detailLine = presentation.detailLine?.[locale] || '';
  const duration = formatDuration(presentation.durationMs, i18n.locale);
  const showInlineClose = matterStatus !== 'cancelled' && (
    presentation.phase === 'effect_unknown'
    || presentation.phase === 'failed'
    || presentation.phase === 'needs_user'
    || presentation.phase === 'queued'
    || legacyCompat
  );
  const surfaceActions = presentation.actions.filter(a => (
    a.kind !== 'open_detail' && (a.kind !== 'close_matter' || showInlineClose)
  ));
  const hasEvidenceSummary = Boolean(
    evidenceFacts
    && (evidenceFacts.evidenceCaptured || evidenceFacts.toolCallCount > 0 || evidenceFacts.deniedToolCount > 0 || evidenceFacts.failedToolCount > 0),
  );
  const hasContent = Boolean(
    trimmedSummary
    || detailLine
    || presentation.attentionFlags.length > 0
    || surfaceActions.length > 0
    || hasEvidenceSummary
    || (evidenceRefs && evidenceRefs.length > 0),
  );
  if (!hasContent) return null;

  const flagCopy = (flag: MatterPresentationV1['attentionFlags'][number]) => {
    switch (flag) {
      case 'zero_tool_execution':
        return isZh ? '未观测到实际本地工具执行，谨防口头自证' : 'No actual local tool execution observed';
      case 'partial_execution_with_denials':
        return isZh ? '部分操作受审批拒绝或局部失败影响' : 'Some operations were denied or failed';
      case 'uncommitted_worktree_changes':
        return isZh ? '托管工作树存在未提交改动' : 'Managed worktree has uncommitted changes';
      case 'report_truncated':
        return isZh ? '报告超出内联上限，已保留完整溢出归档' : 'Report exceeded inline cap; full overflow artifact preserved';
    }
  };

  const evidencePills: string[] = [];
  if (evidenceFacts && evidenceFacts.evidenceCaptured) {
    if (evidenceFacts.toolCallCount > 0) {
      evidencePills.push(isZh ? `已执行 ${evidenceFacts.toolCallCount} 项工具调用` : `${evidenceFacts.toolCallCount} tool calls`);
    }
    if (evidenceFacts.deniedToolCount > 0) {
      evidencePills.push(isZh ? `${evidenceFacts.deniedToolCount} 项审批被拒` : `${evidenceFacts.deniedToolCount} denied`);
    }
    if (evidenceFacts.failedToolCount > 0) {
      evidencePills.push(isZh ? `${evidenceFacts.failedToolCount} 项失败` : `${evidenceFacts.failedToolCount} failed`);
    }
  }
  if (worktreeFacts && (worktreeFacts.aheadCommits > 0 || worktreeFacts.dirtyCount > 0 || worktreeFacts.untrackedCount > 0)) {
    if (worktreeFacts.aheadCommits > 0) {
      evidencePills.push(isZh ? `${worktreeFacts.aheadCommits} 个新增提交` : `${worktreeFacts.aheadCommits} commits ahead`);
    }
    const dirtyTotal = worktreeFacts.dirtyCount + worktreeFacts.untrackedCount;
    if (dirtyTotal > 0) {
      evidencePills.push(isZh ? `${dirtyTotal} 处未提交改动` : `${dirtyTotal} uncommitted changes`);
    }
  }

  return (
    <section
      className="matter-presentation-card"
      data-phase={presentation.phase}
      data-tone={presentation.tone}
      aria-label={presentation.badgeLabel[locale]}
    >
      <header className="matter-presentation-head">
        <strong className="matter-presentation-title">
          <PeerIcon
            name={presentation.tone === 'good' ? 'check' : presentation.tone === 'danger' || presentation.tone === 'warn' ? 'warning' : 'info'}
            size={14}
          />
          <span>{presentation.badgeLabel[locale]}</span>
        </strong>
        {duration ? <span className="matter-presentation-duration">{duration}</span> : null}
      </header>
      {detailLine ? <p className="matter-presentation-detail">{detailLine}</p> : null}
      {presentation.attentionFlags.length > 0 ? (
        <ul className="matter-presentation-flags">
          {presentation.attentionFlags.map(flag => (
            <li key={flag} data-attention-flag={flag}>
              <PeerIcon name="warning" size={12} />
              <span>{flagCopy(flag)}</span>
            </li>
          ))}
        </ul>
      ) : null}
      {evidencePills.length > 0 ? (
        <div className="matter-presentation-evidence">
          {evidencePills.map(text => <span key={text} className="matter-presentation-fact">{text}</span>)}
        </div>
      ) : null}
      {trimmedSummary ? (
        <div className="projection-summary matter-presentation-summary">
          <MarkdownMessage content={trimmedSummary} />
        </div>
      ) : null}
      {surfaceActions.length > 0 ? (() => {
        const primaryActionId = surfaceActions.find(a => a.enabled)?.actionId;
        return (
          <div className="matter-presentation-actions">
            {surfaceActions.map(action => (
              <button
                key={action.actionId}
                type="button"
                className={action.actionId === primaryActionId ? 'matter-role-go' : 'matter-ledger-cancel'}
                data-presentation-action={action.kind}
                disabled={busy || !action.enabled}
                title={!action.enabled && action.blockedReason ? action.blockedReason[locale] : undefined}
                onClick={() => onAction(action)}
              >
                {action.label[locale]}
              </button>
            ))}
          </div>
        );
      })() : null}
      {evidenceRefs?.length ? (
        <MatterEvidence
          i18n={i18n}
          owner={isZh ? '交付快照' : 'Delivery snapshot'}
          refs={evidenceRefs}
          onOpen={ref => onEvidence(ref, undefined, deliveryTask)}
          context={{ workspaceId, matterId, task: deliveryTask }}
        />
      ) : null}
      {delivered && latestRun ? (
        <button type="button" className="matter-callout-sublink" onClick={() => onRun(latestRun)}>
          <span>{calloutRunLabel(latestRun, totalRuns, true, i18n)}</span>
          <span>{i18n.t('projectAgent.matterFailure.openRun')}<PeerIcon name="chevronRight" size={12} /></span>
        </button>
      ) : null}
    </section>
  );
}

function MatterCover({ matter, runs, botName, isZh, i18n, onOrigin, createdAt, action, criteriaDefaultOpen, notice, afterCriteria }: {
  matter: Matter; runs: readonly MatterRun[]; botName: string; isZh: boolean; i18n: I18nRuntime; createdAt?: string; action: React.ReactNode;
  criteriaDefaultOpen: boolean; notice?: ReactNode; afterCriteria?: ReactNode;
  onOrigin?: (message: string, groupId?: string) => void;
}) {
  const [criteriaExpanded, setCriteriaExpanded] = useState(criteriaDefaultOpen);
  useEffect(() => { setCriteriaExpanded(criteriaDefaultOpen); }, [matter.matterId, criteriaDefaultOpen]);
  const projection = useProjection();
  const projectedItem = projection?.snapshot?.items.find(m => m.matterId === matter.matterId);
  const authoritative = projectedItem?.presentation ?? matter.presentation;
  const presented = matterPresentation({
    ...matter,
    runs,
    ...(authoritative ? { presentation: authoritative } : {}),
  });
  const status = authoritative ? presentationPhaseToDisplay(authoritative.phase) : presented.display;
  const statusActive = authoritative
    ? (authoritative.phase === 'running' || authoritative.phase === 'settling')
    : isActiveMatterStatus(status, presented.reviewPhase);
  const locale: 'zh' | 'en' = isZh ? 'zh' : 'en';
  const badgeText = authoritative ? authoritative.badgeLabel[locale] : i18n.t(presented.labelKey);
  const durationText = formatDuration(authoritative?.durationMs, i18n.locale);
  const source = matter.source;
  const message = source?.validity === 'available'
    ? source.originKind === 'group_chat' ? source.originMessageId : source.messageId
    : !source ? matter.originMessageId : undefined;
  const groupId = source?.validity === 'available' && source.originKind === 'group_chat' ? source.originGroupChatId : undefined;
  const criteria = typeof matter.doneMeans === 'string' ? [{ id: 'done', text: matter.doneMeans, status: 'open' }] : matter.doneMeans;
  const met = criteria.filter(item => item.status === 'met').length;
  return <>
    <header className="matter-ledger-cover">
      <div><CraftedObjectIcon kind="matter" size={20} /><h2><code>#{matter.number}</code> {matter.title}</h2></div>
      <div className="matter-ledger-meta">
        <span
          className="matter-ledger-status"
          data-status={status}
          data-tone={authoritative?.tone}
          data-phase={authoritative?.phase}
          data-lifecycle={presented.lifecycle}
          data-review-phase={presented.reviewPhase}
          data-active={statusActive ? 'true' : undefined}
          title={authoritative?.detailLine?.[locale] ?? (!projection && presented.hintKey ? i18n.t(presented.hintKey) : undefined)}
        >
          {badgeText}
          {!authoritative && !projection && presented.hintKey ? <span className="matter-lifecycle-hint">{i18n.t(presented.hintKey)}</span> : null}
        </span>
        {durationText ? <>
          <span className="matter-meta-sep" aria-hidden="true">·</span>
          <span className="matter-ledger-duration">{durationText}</span>
        </> : null}
        <span className="matter-meta-sep" aria-hidden="true">·</span>
        <span>{isZh ? '主持' : 'Host'} {botName}</span>
        {message && onOrigin ? <>
          <span className="matter-meta-sep" aria-hidden="true">·</span>
          {projection && source?.originKind !== 'group_chat' && source?.chatId && source.chatId !== projection.scope.logicalConversationId
            ? <LegacyOrigin sourceConversationId={source.chatId}
              originalOrdinal={'originalOrdinal' in source && typeof source.originalOrdinal === 'number' ? source.originalOrdinal : undefined} messageId={message} jump={onOrigin}/>
            : <button className="matter-origin-link" type="button" onClick={() => onOrigin(message, groupId)}>
            <span>{groupId ? (isZh ? '群聊来源' : 'Group origin') : (isZh ? '主对话' : 'Main chat')}</span>
            {createdAt && <time dateTime={createdAt}>{new Date(createdAt).toLocaleTimeString(isZh ? 'zh-CN' : 'en',
              { hour: '2-digit', minute: '2-digit' })}</time>}
            <PeerIcon name="arrowUpRight" size={11} />
          </button>}
        </> : null}
        {action}
      </div>
    </header>
    {authoritative?.phase !== 'cancelled' && authoritative?.phase !== 'done'
      ? <MatterAttentionStrip attention={matter.attention} i18n={i18n} />
      : null}
    <MatterWaitLinks links={matter.waitLinks} isZh={isZh} />
    {(matter.openGate || matter.lastGate) && <DecisionGateView surface="detail" i18n={i18n}
      reference={(matter.openGate ?? matter.lastGate)!} initial={matter.openGate ?? matter.lastGate} />}
    {notice}
    <div className="matter-frost-card">
      <details className="matter-fold matter-card-fold" open={criteriaExpanded} onToggle={event => setCriteriaExpanded(event.currentTarget.open)}>
        <summary>
          <span className="matter-fold-label"><PeerIcon name="chevronRight" size={13} /><span>{isZh ? '完成标准' : 'Done means'}</span></span>
          <span className="matter-fold-summary">{met} / {criteria.length} {isZh ? '已验' : 'verified'}</span>
        </summary>
        {met < criteria.length && matter.candidateReview?.verification === 'passed'
          ? <p className="matter-callout-desc matter-criteria-verification-hint">{i18n.t('projectAgent.matterReview.verificationHint')}</p> : null}
        <ul className="matter-ledger-criteria">{criteria.map(item => {
          const criterionStatus = item.status || 'open';
          return <li key={item.id}>
            <span className="matter-criterion-mark" data-status={criterionStatus}><PeerIcon name={criterionStatus === 'met' ? 'check' : criterionStatus === 'waived' ? 'minus' : 'circle'} size={14} /></span>
            <span>{item.text}</span>
            <small data-status={criterionStatus}>{criterionStatus === 'met' ? (isZh ? '已验' : 'Verified') : criterionStatus === 'waived' ? (isZh ? '已豁免' : 'Waived') : (isZh ? '待验' : 'Pending')}</small>
          </li>;
        })}</ul>
      </details>
    </div>
    {afterCriteria}
  </>;
}

function MatterRevisionDrawer({ workspaceId, matterId, revision, isZh, owner, busy, onClose, onAccepted }: {
  workspaceId: string; matterId: string; revision: number; isZh: boolean; owner: boolean; busy: boolean;
  onClose: () => void; onAccepted: () => void;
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
      method: 'request_revision', workspaceId, matterId,
      expectedRevision: current.expectedRevision, body: current.body, mustFix: current.mustFix, operationId: current.operationId,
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
  return <form className="matter-revision-drawer" onSubmit={event => { event.preventDefault(); void submit(); }}>
    <textarea value={body} maxLength={8000} aria-label={isZh ? '修改意见' : 'Revision note'}
      placeholder={owner
        ? (isZh ? '写下需要改的地方，提交后主持机器人会继续修改…' : 'Describe what should change…')
        : (isZh ? '如你也想插手提改动意见，直接输入并发送，原执行引擎会在同一工作树继续改…' : 'Add a note and the same engine will keep working in this tree…')}
      onChange={event => setBody(event.target.value)} />
    <div className="matter-revision-actions">
      <button type="button" className="matter-ledger-cancel" onClick={onClose}>{isZh ? '收起' : 'Close'}</button>
      <button type="submit" className="matter-role-go" disabled={busy || !body.trim()}>{owner ? (isZh ? '发回修改' : 'Send back') : (isZh ? '发送修改意见' : 'Send note')}</button>
    </div>
    {note ? <p role="status">{note}</p> : null}
  </form>;
}

function MatterStatusConfirm({ kind, number, live, isZh, busy, onConfirm, onDismiss }: {
  kind: 'reopen' | 'cancel'; number: number; live: boolean; isZh: boolean; busy: boolean;
  onConfirm: () => void; onDismiss: () => void;
}) {
  const copy = kind === 'cancel'
    ? matterCancelConfirmCopy(number, live, isZh)
    : { title: isZh ? `确认重开任务书 #${number}？` : `Reopen matter #${number}?`, detail: isZh ? '无需填写理由' : 'No reason is required.' };
  return <div className="matter-status-confirm" role="group" aria-label={copy.title}>
    <div>
      <p>{copy.title}</p>
      <small>{copy.detail}</small>
    </div>
    <div className="matter-status-confirm-actions">
      <button type="button" className="matter-status-confirm-back" disabled={busy} onClick={onDismiss}>{isZh ? '返回' : 'Back'}</button>
      <button type="button" className="matter-status-confirm-go" disabled={busy} onClick={onConfirm}>
        {kind === 'cancel' ? (isZh ? '确认取消' : 'Confirm cancel') : (isZh ? '确认重开' : 'Confirm reopen')}
      </button>
    </div>
  </div>;
}

function MatterStateDetails({ parentWait, workspaceId, matter, runs, i18n, error, omitCurrentDelivery, onEvidence }: {
  workspaceId: string; matter: Matter; runs: readonly MatterRun[]; i18n: I18nRuntime; error: string;
  parentWait?: string; omitCurrentDelivery?: boolean;
  onEvidence: OpenMatterEvidence; onRecovery: () => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  const deliveries = [
    ...(!omitCurrentDelivery && matter.delivery ? [matter.delivery] : []),
    ...[...matter.deliveryHistory].reverse(),
  ];
  const status = deriveMatterDisplayState({ ...matter, runs });
  const remaining = matter.review?.briefRevision === matter.briefRevision ? matter.review.remainingCriteria : undefined;
  const openPulls = (matter.deliverables ?? []).filter(item => item.kind === 'pr' && item.validity === 'available'
    && item.sourceRef.observedState === 'open');
  const reasons = [
    ...openPulls.map(item => zh ? `${item.label} · 已观测为开放` : `${item.label} · observed open`),
    typeof remaining === 'number' && remaining > 0 ? (zh ? `${remaining} 项完成标准待核验` : `${remaining} criteria await review`) : null,
    matter.review?.candidateAvailable === false ? (zh ? '验收版本已不可读取' : 'The reviewed version is unavailable') : null,
    error.startsWith('DELIVERY_') ? error : null,
  ].filter(Boolean);
  return <>
    {matter.waiting && status !== 'attention' && matter.waiting.source.ref !== matter.needsYouDecision?.requestId && <div className="matter-ledger-banner" data-tone="wait">
      <strong>{zh ? '等待中' : 'Waiting'}</strong><p>{parentWait ?? matterWaitReason(matter.waiting.reason, zh)}</p>
    </div>}
    {status !== 'delivered' && reasons.length > 0 && <div className="matter-ledger-banner" data-tone="warning" role="status">
      <strong>{zh ? '结项前待核对' : 'Before closing'}</strong>
      {reasons.map(reason => <p key={reason}>{reason}</p>)}
    </div>}
    {matter.cancelReason && <div className="matter-ledger-banner" data-tone="wait"><p>{matter.cancelReason}</p></div>}
    {deliveries.map((delivery, index) => {
      const candidate = delivery.review?.candidate;
      const task = candidate && 'sessionId' in candidate ? matterEvidenceTask(runs.find(run =>
        run.sessionId === candidate.sessionId && run.followUpEpoch === candidate.followUpEpoch)) : undefined;
      return <div className="matter-ledger-banner" key={delivery.deliveredAt} data-tone="success">
        <header><strong>{zh ? '交付快照' : 'Delivery snapshot'} {deliveries.length - index}</strong><MatterTime value={delivery.deliveredAt} isZh={zh} /></header>
        <p>{delivery.summary}</p>
        <MatterEvidence i18n={i18n} owner={zh ? '交付快照' : 'Delivery snapshot'} refs={delivery.evidenceRefs ?? []}
          onOpen={ref => onEvidence(ref, undefined, task)} context={{ workspaceId, matterId: matter.matterId, task }} />
      </div>;
    })}
  </>;
}
