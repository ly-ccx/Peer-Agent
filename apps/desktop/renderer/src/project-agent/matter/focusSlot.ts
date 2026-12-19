import type {
  AttentionFlag,
  AvailableAction,
  DecisionGate,
  ExecutionEvidenceFact,
  Matter,
  MatterDecision,
  MatterPresentationPhase,
  MatterPresentationTone,
  MatterPresentationV1,
  MatterProjectionV2,
  MatterRun,
  WorktreeFacts,
} from '@peer-agent/protocol';
import type { BotChatCard } from '../state/botConversationState';
import type { MatterPresentation } from '../state/matterDisplayState';
import { matterWaitReason, type LiveRunProgress } from './collaboration.ts';

export type MatterFocusPriority = 'P1' | 'P2' | 'P3' | 'P4';

export type MatterDetailTabId = 'report' | 'diff' | 'runs' | 'timeline' | 'details';

export type FocusPendingItem =
  | {
      readonly kind: 'approval';
      readonly id: string;
      readonly card: BotChatCard;
      readonly runOrigin?: { readonly run: MatterRun; readonly label: string };
    }
  | {
      readonly kind: 'decision_gate';
      readonly id: string;
      readonly gate: DecisionGate;
      readonly reasonTag?: string;
    }
  | {
      readonly kind: 'legacy_decision';
      readonly id: string;
      readonly decision: MatterDecision;
      readonly reasonTag?: string;
    }
  | {
      readonly kind: 'reconcile';
      readonly id: 'reconcile';
      readonly unconfirmedStop: boolean;
      readonly unconfirmedStopLabel?: string;
      readonly detailLine: string;
      readonly primaryAction?: AvailableAction;
      readonly secondaryAction?: AvailableAction;
    }
  | {
      readonly kind: 'owner_confirm';
      readonly id: 'owner_confirm';
      readonly detailLine: string;
    };

export type MatterFocusSlot =
  | {
      readonly priority: 'P1';
      readonly kind: 'pending_queue';
      readonly tone: 'warn';
      readonly items: readonly FocusPendingItem[];
    }
  | {
      readonly priority: 'P2';
      readonly kind: 'running';
      readonly tone: 'run';
      readonly isParallel: boolean;
      readonly activeRunCount: number;
      readonly doneRunCount: number;
      readonly isReviewActive: boolean;
      readonly isFinalizing: boolean;
      readonly reviewPhase?: string;
      readonly liveSource?: 'activity' | 'phase';
      readonly title: string;
      readonly tag?: string;
      readonly detailLine?: string;
      readonly liveRun?: MatterRun;
      readonly canStop: boolean;
    }
  | {
      readonly priority: 'P3';
      readonly kind: 'dirty_worktree';
      readonly tone: 'warn';
      readonly phase: MatterPresentationPhase;
      readonly dirtyCount: number;
      readonly title: string;
      readonly tag: string;
      readonly detailLine: string;
      readonly primaryAction?: AvailableAction;
      readonly secondaryAction?: AvailableAction;
      readonly discardAction?: AvailableAction;
    }
  | {
      readonly priority: 'P3';
      readonly kind: 'merge_ready';
      readonly tone: 'done';
      readonly phase: MatterPresentationPhase;
      readonly aheadCommits: number;
      readonly title: string;
      readonly tag?: string;
      readonly detailLine: string;
      readonly primaryAction?: AvailableAction;
      readonly discardAction?: AvailableAction;
    }
  | {
      readonly priority: 'P3';
      readonly kind: 'action_needed';
      readonly tone: 'warn' | 'err' | 'neutral';
      readonly phase?: MatterPresentationPhase;
      readonly title: string;
      readonly tag?: string;
      readonly detailLine: string;
      readonly attentionFlags: readonly AttentionFlag[];
      readonly primaryAction?: AvailableAction;
      readonly secondaryAction?: AvailableAction;
      readonly fallbackPrimaryKind?: 'rerun' | 'retry_finalization' | 'close';
      readonly fallbackSecondaryKind?: 'close' | 'cancel' | 'revise';
      readonly reviewPhase?: string;
      readonly reviewFailed?: boolean;
      readonly isWaiting?: boolean;
    }
  | {
      readonly priority: 'P4';
      readonly kind: 'settled_strip';
      readonly tone: 'done' | 'warn' | 'neutral';
      readonly phase?: MatterPresentationPhase;
      readonly text: string;
      readonly jumpToMainChat: boolean;
      readonly canReopen: boolean;
    }
  | {
      readonly priority: 'P4';
      readonly kind: 'answered_gate';
      readonly tone: 'neutral';
      readonly gate: DecisionGate;
    }
  | {
      readonly priority: 'P4';
      readonly kind: 'none';
    };

export type MatterFocusSlotInput = {
  readonly matter: Matter;
  readonly runs: readonly MatterRun[];
  readonly presentation?: MatterPresentationV1 | null;
  readonly projected?: MatterProjectionV2 | null;
  readonly presented: MatterPresentation;
  readonly directApprovals?: readonly BotChatCard[];
  readonly liveProgress?: LiveRunProgress | null;
  readonly liveReviewAction?: string | null;
  readonly reviewElapsed?: string;
  readonly isReviewActive: boolean;
  readonly isReviewFailed: boolean;
  readonly awaitingConfirmation: boolean;
  readonly ownerWait: boolean;
  readonly finalizing: boolean;
  readonly recoverable: boolean;
  readonly failedRun?: MatterRun;
  readonly failureTitle?: string;
  readonly failureReason?: string;
  readonly parentWait?: string;
  readonly durationLabel?: string | null;
  readonly hasMainChatReply: boolean;
  readonly canReopen: boolean;
  readonly isZh: boolean;
  readonly botName: string;
  readonly attentionReasonLabel?: string;
};

export type MatterTabItem = {
  readonly id: MatterDetailTabId;
  readonly label: string;
  readonly count?: number;
};

export type MatterTabsInput = {
  readonly matter: Matter;
  readonly runs: readonly MatterRun[];
  readonly presentation?: MatterPresentationV1 | null;
  readonly inlineReportSummary?: string | null;
  readonly timelineCount: number;
  readonly isWide: boolean;
  readonly isZh: boolean;
};

const ACTIVE_RUN_STATES = new Set(['queued', 'running', 'waiting', 'stopping', 'reserved']);
const LIVE_RUN_STATES = new Set(['queued', 'running', 'waiting', 'stopping', 'reserved']);

function hasAnyLiveRun(runs: readonly Pick<MatterRun, 'state' | 'hostStatus'>[]): boolean {
  return runs.some(run => run.hostStatus === 'running' || LIVE_RUN_STATES.has(run.state ?? ''));
}

/** Returns distinct active sessions (deduped by sessionId, newest epoch wins). */
export function selectActiveMatterRuns(
  runs: readonly MatterRun[],
  matter?: Pick<Matter, 'status'> | null,
  presentation?: MatterPresentationV1 | null,
): MatterRun[] {
  const terminal = presentation
    ? (presentation.phase === 'done' || presentation.phase === 'cancelled')
    : (matter?.status === 'delivered' || matter?.status === 'cancelled');
  if (terminal) return [];

  const latestBySession = new Map<string, MatterRun>();
  for (const run of runs) {
    const existing = latestBySession.get(run.sessionId);
    if (!existing || run.followUpEpoch > existing.followUpEpoch) {
      latestBySession.set(run.sessionId, run);
    }
  }
  return [...latestBySession.values()].filter(run =>
    run.hostStatus === 'running'
    || run.hostStatus === 'verifying'
    || ACTIVE_RUN_STATES.has(run.state ?? ''),
  );
}

function isAuthoritativeTerminal(
  matter: Pick<Matter, 'status'>,
  presentation?: MatterPresentationV1 | null,
): boolean {
  if (presentation) {
    return presentation.phase === 'done' || presentation.phase === 'cancelled';
  }
  return matter.status === 'delivered' || matter.status === 'cancelled';
}

function dirtyWorktreeCount(worktreeFacts?: WorktreeFacts | null): number {
  if (!worktreeFacts) return 0;
  return (worktreeFacts.dirtyCount ?? 0) + (worktreeFacts.untrackedCount ?? 0);
}

export function isDirtyWorktreeState(
  presentation?: MatterPresentationV1 | null,
  worktreeFacts?: WorktreeFacts | null,
): boolean {
  if (!presentation) return false;
  if (presentation.phase === 'done' || presentation.phase === 'cancelled') return false;
  if (presentation.attentionFlags.includes('uncommitted_worktree_changes')) return true;
  if (presentation.actions.some(a => a.kind === 'inspect_dirty_worktree' && a.enabled)) return true;
  return presentation.phase === 'needs_user' && dirtyWorktreeCount(worktreeFacts) > 0;
}

export function isMergeReadyState(
  presentation?: MatterPresentationV1 | null,
  worktreeFacts?: WorktreeFacts | null,
): boolean {
  if (!presentation) return false;
  if (presentation.phase === 'cancelled') return false;
  if (isDirtyWorktreeState(presentation, worktreeFacts)) return false;
  if (presentation.actions.some(a => a.kind === 'merge_worktree' && a.enabled)) return true;
  return presentation.phase === 'needs_user'
    && (worktreeFacts?.aheadCommits ?? 0) > 0
    && dirtyWorktreeCount(worktreeFacts) === 0;
}

function pickEnabledAction(
  presentation: MatterPresentationV1 | null | undefined,
  kind: AvailableAction['kind'],
): AvailableAction | undefined {
  return presentation?.actions.find(a => a.kind === kind && a.enabled);
}

function pickActionableSurfaceActions(
  presentation: MatterPresentationV1 | null | undefined,
): AvailableAction[] {
  if (!presentation) return [];
  return presentation.actions
    .filter(a => a.enabled && a.kind !== 'open_detail' && a.kind !== 'answer_gate')
    .sort((left, right) => left.priority - right.priority);
}

function defaultAttentionTag(reason: string | undefined, isZh: boolean): string | undefined {
  if (!reason) return undefined;
  switch (reason) {
    case 'paused':
      return isZh ? '已暂停自动重试' : 'Auto-retry paused';
    case 'unknown_stop':
      return isZh ? '未确认原进程停止' : 'Stop unconfirmed';
    case 'worker_fenced':
      return isZh ? '执行者已隔离' : 'Worker isolated';
    case 'orphan_unhandled':
      return isZh ? '暂无活跃执行者' : 'No active worker';
    case 'facts_unavailable':
      return isZh ? '状态待核实' : 'Status unverified';
    default:
      return undefined;
  }
}

/**
 * Deterministic Zone 2 Focus Slot selector.
 * Strict mutual-exclusion priority: P1 > P2 > P3 > P4.
 * Guarantees at most 1 action card and at most 1 solid primary CTA at any moment.
 */
export function selectMatterFocusSlot(input: MatterFocusSlotInput): MatterFocusSlot {
  const {
    matter,
    runs,
    presentation,
    presented,
    directApprovals = [],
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
    failureTitle,
    failureReason,
    parentWait,
    durationLabel,
    hasMainChatReply,
    canReopen,
    isZh,
    botName,
    attentionReasonLabel,
  } = input;

  const locale: 'zh' | 'en' = isZh ? 'zh' : 'en';
  const terminal = isAuthoritativeTerminal(matter, presentation);
  const activeRuns = selectActiveMatterRuns(runs, matter, presentation);
  const isParallel = activeRuns.length >= 2;
  const dirty = isDirtyWorktreeState(presentation, matter.worktreeFacts);
  const mergeReady = isMergeReadyState(presentation, matter.worktreeFacts);

  // =========================================================================
  // P1 · Immediate User Action Required (Approvals / Decisions / Reconcile)
  // Strictly suppresses generic rerun/close cards & legacy Finalization cards.
  // =========================================================================
  if (!terminal) {
    const pendingItems: FocusPendingItem[] = [];

    for (const card of directApprovals) {
      if (card.resolvedState === 'resolved') continue;
      const run = card.refs?.sessionId
        ? runs.find(r => r.sessionId === card.refs?.sessionId)
        : undefined;
      const runIndex = run ? runs.length - runs.indexOf(run) : undefined;
      pendingItems.push({
        kind: 'approval',
        id: card.cardId,
        card,
        ...(run && runIndex
          ? { runOrigin: { run, label: isZh ? `#${runIndex} 执行现场` : `Run #${runIndex}` } }
          : {}),
      });
    }

    const openGate = matter.openGate?.status === 'open' ? matter.openGate : undefined;
    if (openGate) {
      pendingItems.push({
        kind: 'decision_gate',
        id: openGate.gateId,
        gate: openGate,
        reasonTag: attentionReasonLabel || defaultAttentionTag(matter.attention?.needsAttention ? matter.attention.reason : undefined, isZh),
      });
    }

    const pendingDecision = matter.needsYouDecision && !matter.needsYouDecision.answerReceiptId
      ? matter.needsYouDecision
      : undefined;
    if (pendingDecision && !openGate) {
      pendingItems.push({
        kind: 'legacy_decision',
        id: pendingDecision.requestId,
        decision: pendingDecision,
        reasonTag: attentionReasonLabel || defaultAttentionTag(matter.attention?.needsAttention ? matter.attention.reason : undefined, isZh),
      });
    }

    const isReconcile = presentation?.phase === 'effect_unknown'
      || (!presentation && (matter.attention?.reason === 'unknown_stop' || matter.attention?.reason === 'worker_fenced'));
    if (isReconcile) {
      const unconfirmedStop = matter.attention?.reason === 'unknown_stop'
        || matter.attention?.reason === 'worker_fenced';
      const unconfirmedStopLabel = matter.attention?.reason === 'worker_fenced'
        ? (isZh ? '执行者已隔离' : 'Worker isolated')
        : (isZh ? '未确认原进程停止' : 'Stop unconfirmed');
      const detailLine = presentation?.detailLine?.[locale]
        || (isZh
          ? '上次运行中断时未收到停止回执。如你已确认无残留影响，可直接核对并关闭。'
          : 'The previous run stopped without confirmation. If no side effects remain, you can reconcile and close it.');
      pendingItems.push({
        kind: 'reconcile',
        id: 'reconcile',
        unconfirmedStop,
        ...(unconfirmedStop ? { unconfirmedStopLabel } : {}),
        detailLine,
        primaryAction: pickEnabledAction(presentation, 'reconcile_unknown'),
        secondaryAction: pickEnabledAction(presentation, 'close_matter'),
      });
    }

    if (pendingItems.length === 0 && !dirty && !mergeReady && (ownerWait || awaitingConfirmation)) {
      const rawWait = matter.waitingOn?.reason || matter.waiting?.reason;
      const waitText = (rawWait ? matterWaitReason(rawWait, isZh) : undefined)
        || presentation?.detailLine?.[locale]
        || (isZh ? '请确认当前结果是否满足交付要求并可以结案。' : 'Confirm whether the result is ready to close.');
      pendingItems.push({
        kind: 'owner_confirm',
        id: 'owner_confirm',
        detailLine: waitText,
      });
    }

    if (pendingItems.length > 0) {
      return {
        priority: 'P1',
        kind: 'pending_queue',
        tone: 'warn',
        items: pendingItems,
      };
    }
  }

  // =========================================================================
  // P2 · Active Running / Settling / Reviewing
  // =========================================================================
  const latestRun = runs[0];
  const latestFinalizing = latestRun?.finalizationState?.kind === 'queued'
    || latestRun?.finalizationState?.kind === 'running';
  const hasLiveProcess = hasAnyLiveRun(runs);
  const legacySettledRunningMismatch = Boolean(
    matter.legacyCompat && presentation?.phase === 'running' && !hasLiveProcess && !finalizing && !isReviewActive,
  );
  const awaitingStartAfterGate = !presentation
    && !hasLiveProcess
    && !finalizing
    && !latestFinalizing
    && !isReviewActive
    && !matter.openGate
    && Boolean(matter.lastGate);
  const isRunningPhase = !terminal && !legacySettledRunningMismatch && !awaitingStartAfterGate && (
    presentation?.phase === 'running'
    || presentation?.phase === 'settling'
    || (!presentation && (presented.display === 'running' || isReviewActive || finalizing || latestFinalizing))
  );

  if (isRunningPhase) {
    const doneRunCount = Math.max(0, runs.length - activeRuns.length);
    let title: string;
    if (isParallel) {
      title = isZh
        ? `${activeRuns.length} 个并行现场协作中`
        : `${activeRuns.length} parallel runs active`;
    } else if (finalizing || latestFinalizing || presentation?.phase === 'settling') {
      const queuedFinal = latestRun?.finalizationState?.kind === 'queued';
      title = presentation?.badgeLabel[locale]
        || (queuedFinal
          ? (isZh ? '已排队，等待主机器人收尾…' : 'Queued for bot follow-up…')
          : (isZh ? '主机器人正在收尾中…' : 'Bot is finalizing the report…'));
    } else if (isReviewActive) {
      title = liveReviewAction
        || (presented.reviewPhase === 'verifying'
          ? (isZh ? '正在独立运行核验' : 'Running independent verification')
          : presented.reviewPhase === 'submitting'
            ? (isZh ? '执行者已交卷，正在整理结果' : 'Worker submitted result; preparing review')
            : (isZh ? `${botName} 正在审阅报告与代码改动` : `${botName} is reviewing the report and diff`));
    } else if (liveProgress?.tool?.label) {
      title = liveProgress.tool.label;
    } else if (liveProgress?.summary) {
      title = liveProgress.summary;
    } else {
      title = presentation?.badgeLabel[locale]
        || (isZh ? '正在推进执行' : 'Execution in progress');
    }

    const rawDetail = isParallel
      ? (isZh
        ? '多个子执行现场正在独立推进，完成后将自动汇总结果。'
        : 'Multiple execution runs are progressing in parallel and will converge automatically.')
      : (liveProgress?.preview
        || (liveProgress && liveProgress.summary !== title ? liveProgress.summary : undefined)
        || (presentation?.detailLine?.[locale] !== title ? presentation?.detailLine?.[locale] : undefined)
        || (isReviewActive && matter.candidateReview?.leadSummary ? matter.candidateReview.leadSummary : undefined));

    const tag = isParallel
      ? (isZh ? `${doneRunCount} 已完成 · ${activeRuns.length} 执行中` : `${doneRunCount} done · ${activeRuns.length} running`)
      : (reviewElapsed || durationLabel || undefined);

    return {
      priority: 'P2',
      kind: 'running',
      tone: 'run',
      isParallel,
      activeRunCount: activeRuns.length,
      doneRunCount,
      isReviewActive,
      isFinalizing: finalizing || latestFinalizing || presentation?.phase === 'settling',
      ...(presented.reviewPhase ? { reviewPhase: presented.reviewPhase } : {}),
      ...(isReviewActive ? { liveSource: liveReviewAction ? 'activity' : 'phase' } : {}),
      title,
      ...(tag ? { tag } : {}),
      ...(rawDetail ? { detailLine: rawDetail } : {}),
      liveRun: activeRuns[0] ?? latestRun,
      canStop: hasLiveProcess,
    };
  }

  // =========================================================================
  // P3 · Delivery Action Required / Recoverable Blocked or Failed
  // =========================================================================
  if (!terminal && dirty && presentation) {
    const dirtyCount = dirtyWorktreeCount(matter.worktreeFacts);
    const title = dirtyCount > 0
      ? (isZh
        ? `工作树有 ${dirtyCount} 处未提交改动`
        : `Worktree has ${dirtyCount} uncommitted ${dirtyCount === 1 ? 'change' : 'changes'}`)
      : presentation.badgeLabel[locale];
    const detailLine = presentation.detailLine?.[locale]
      || (isZh
        ? '请先查看未提交差异或让执行助手补交提交，提交后再合回分支。'
        : 'Inspect the uncommitted diff or ask the worker to commit before merging.');
    return {
      priority: 'P3',
      kind: 'dirty_worktree',
      tone: 'warn',
      phase: presentation.phase,
      dirtyCount,
      title,
      tag: isZh ? '提交后可合回' : 'Commit before merging',
      detailLine,
      primaryAction: pickEnabledAction(presentation, 'inspect_dirty_worktree'),
      secondaryAction: pickEnabledAction(presentation, 'ask_worker_commit'),
      discardAction: pickEnabledAction(presentation, 'discard_worktree'),
    };
  }

  if (!terminal && mergeReady && presentation) {
    const aheadCommits = matter.worktreeFacts?.aheadCommits ?? 0;
    const title = aheadCommits > 0
      ? (isZh
        ? `已完成 · ${aheadCommits} 笔提交待合回`
        : `Ready · ${aheadCommits} ${aheadCommits === 1 ? 'commit' : 'commits'} to merge`)
      : presentation.badgeLabel[locale];
    const detailLine = presentation.detailLine?.[locale]
      || (isZh
        ? '隔离工作树已提交变更且状态干净，可确认后合回目标分支。'
        : 'Changes are committed in a clean managed worktree and ready to merge.');
    return {
      priority: 'P3',
      kind: 'merge_ready',
      tone: 'done',
      phase: presentation.phase,
      aheadCommits,
      title,
      tag: isZh ? '工作树干净' : 'Clean worktree',
      detailLine,
      primaryAction: pickEnabledAction(presentation, 'merge_worktree'),
      discardAction: pickEnabledAction(presentation, 'discard_worktree'),
    };
  }

  if (!terminal) {
    const actionable = pickActionableSurfaceActions(presentation);
    const hasOpenPermissions = Boolean(pickEnabledAction(presentation, 'open_permissions'));
    const hasRetryFinalization = recoverable || Boolean(pickEnabledAction(presentation, 'retry_finalization'));
    const hasPresentationFailure = presentation?.phase === 'failed' || presentation?.phase === 'needs_user';
    const hasLegacyFailure = !presentation && (
      Boolean(failedRun)
      || isReviewFailed
      || presented.display === 'blocked'
      || presented.display === 'verification_failed'
    );
    const hasLegacyWaiting = !presentation && (
      presented.display === 'waiting'
      || Boolean(parentWait)
      || Boolean(matter.waiting)
    );
    const latestFinalized = latestRun?.finalizationState?.kind === 'completed';
    const hasLegacyReviewWaiting = !presentation && !latestFinalized && presented.display === 'review' && !isReviewActive && !isReviewFailed && !awaitingConfirmation;
    const hasUnstartedQueued = presentation?.phase === 'queued' && actionable.length > 0 && Boolean(presentation.detailLine?.[locale]);

    if (hasOpenPermissions || hasRetryFinalization || hasPresentationFailure || hasLegacyFailure || hasLegacyWaiting || hasLegacyReviewWaiting || hasUnstartedQueued) {
      const tone: 'warn' | 'err' | 'neutral' = presentation
        ? (presentation.tone === 'danger' ? 'err' : presentation.tone === 'warn' ? 'warn' : 'neutral')
        : (isReviewFailed || presented.display === 'blocked' || presented.display === 'verification_failed' || failedRun
          ? 'err'
          : recoverable ? 'warn' : 'neutral');

      const title = presentation
        ? presentation.badgeLabel[locale]
        : isReviewFailed
          ? (isZh ? '验收唤醒异常' : 'Review follow-up failed')
          : recoverable
            ? (isZh ? '验收唤醒异常' : 'Follow-up interrupted')
            : hasLegacyFailure
              ? (failureTitle || (isZh ? '执行失败' : 'Execution failed'))
              : hasLegacyReviewWaiting
                ? (isZh ? `等待 ${botName} 验收` : `Waiting for ${botName} review`)
                : (isZh ? '等待中' : 'Waiting');

      const detailLine = presentation?.detailLine?.[locale]
        || (isReviewFailed
          ? (isZh ? `未能自动唤醒 ${botName} 进行验收，请检查模型连接后重试。` : `Could not wake ${botName} for review. Check the model connection and retry.`)
          : hasLegacyFailure
            ? (failureReason || (isZh ? '执行未能完成，请查看执行记录。' : 'Execution did not finish. Check the execution run.'))
            : hasLegacyReviewWaiting
              ? (isZh ? `候选结果已提交，正在等待 ${botName} 自动审阅并汇报。` : `Candidate result submitted; waiting for ${botName} to review.`)
              : (parentWait || (matter.waiting?.reason ? matterWaitReason(matter.waiting.reason, isZh) : undefined) || (isZh ? '当前等待外部条件就绪。' : 'Waiting for external readiness.')));

      const [primaryAction, secondaryAction] = actionable;
      const fallbackPrimaryKind: 'rerun' | 'retry_finalization' | 'close' | undefined = primaryAction
        ? undefined
        : recoverable
          ? 'retry_finalization'
          : hasLegacyFailure
            ? 'rerun'
            : undefined;

      return {
        priority: 'P3',
        kind: 'action_needed',
        tone,
        ...(presentation ? { phase: presentation.phase } : {}),
        title,
        ...(durationLabel ? { tag: durationLabel } : {}),
        detailLine,
        attentionFlags: presentation?.attentionFlags ?? [],
        ...(primaryAction ? { primaryAction } : {}),
        ...(secondaryAction ? { secondaryAction } : {}),
        ...(fallbackPrimaryKind ? { fallbackPrimaryKind } : {}),
        ...(presented.reviewPhase && (isReviewFailed || hasLegacyReviewWaiting) ? { reviewPhase: presented.reviewPhase } : {}),
        ...(isReviewFailed ? { reviewFailed: true } : {}),
        ...((hasLegacyWaiting || hasLegacyReviewWaiting) && !hasLegacyFailure ? { isWaiting: true } : {}),
      };
    }
  }

  // =========================================================================
  // P4 · Settled / Clean Done / Cancelled (Zero big action card!)
  // =========================================================================
  const isCancelled = presentation ? presentation.phase === 'cancelled' : matter.status === 'cancelled';
  if (isCancelled) {
    const badge = presentation?.badgeLabel[locale] || (isZh ? '已取消' : 'Cancelled');
    const reason = matter.cancelReason?.trim();
    const text = reason && reason !== badge ? `${badge} · ${reason}` : badge;
    return {
      priority: 'P4',
      kind: 'settled_strip',
      tone: 'neutral',
      phase: 'cancelled',
      text,
      jumpToMainChat: false,
      canReopen,
    };
  }

  const isDone = presentation
    ? presentation.phase === 'done'
    : (matter.status === 'delivered' || latestRun?.finalizationState?.kind === 'completed');
  if (isDone) {
    const flags = presentation?.attentionFlags ?? [];
    const hasWarnFlag = flags.includes('partial_execution_with_denials') || flags.includes('zero_tool_execution');
    if (hasWarnFlag && presentation?.detailLine?.[locale]) {
      return {
        priority: 'P4',
        kind: 'settled_strip',
        tone: 'warn',
        phase: 'done',
        text: presentation.detailLine[locale],
        jumpToMainChat: hasMainChatReply,
        canReopen: false,
      };
    }
    if (hasMainChatReply) {
      return {
        priority: 'P4',
        kind: 'settled_strip',
        tone: presentation?.tone === 'neutral' ? 'neutral' : 'done',
        phase: 'done',
        text: isZh ? '已完成并在主聊汇报结论' : 'Completed and reported in main chat',
        jumpToMainChat: true,
        canReopen: false,
      };
    }
    return { priority: 'P4', kind: 'none' };
  }

  // Answered/settled gate bar right after answering while matter is still in_progress & idle
  if (!matter.openGate && matter.lastGate) {
    return {
      priority: 'P4',
      kind: 'answered_gate',
      tone: 'neutral',
      gate: matter.lastGate,
    };
  }

  return { priority: 'P4', kind: 'none' };
}

export function hasMatterReportContent(
  matter: Pick<Matter, 'latestReportArtifact' | 'delivery'>,
  runs: readonly MatterRun[],
  inlineSummary?: string | null,
): boolean {
  if (matter.latestReportArtifact?.relativePath) return true;
  if (runs.some(run => Boolean(run.reportPath))) return true;
  if (matter.delivery?.summary?.trim()) return true;
  if (inlineSummary?.trim()) return true;
  return false;
}

export function matterDiffBadgeCount(
  matter: Pick<Matter, 'diffSummary' | 'worktreeFacts'>,
): number {
  const summaryCount = matter.diffSummary?.filesChanged ?? 0;
  if (summaryCount > 0) return summaryCount;
  const wf = matter.worktreeFacts;
  if (!wf) return 0;
  return wf.changedFiles.length || (wf.dirtyCount + wf.untrackedCount);
}

export function hasMatterDiffContent(
  matter: Pick<Matter, 'workspaceBinding' | 'diffSummary' | 'latestDiffArtifact' | 'worktreeFacts' | 'legacyCompat'>,
): boolean {
  if (matter.workspaceBinding === 'in_place') return false;
  const count = matterDiffBadgeCount(matter);
  if (count > 0) return true;
  if (matter.latestDiffArtifact?.relativePath && !matter.legacyCompat) {
    // Only show when diffSummary is not explicitly 0 files changed
    if (matter.diffSummary && matter.diffSummary.filesChanged === 0) return false;
    return true;
  }
  return false;
}

/**
 * Dynamic Zone 3 tab builder: zero empty placeholder tabs; hides `details`
 * (and `runs` in parallel mode) in wide 2-column reading mode so left and right
 * columns never duplicate content.
 */
export function selectMatterTabs(input: MatterTabsInput): MatterTabItem[] {
  const { matter, runs, presentation, inlineReportSummary, timelineCount, isWide, isZh } = input;
  const activeRuns = selectActiveMatterRuns(runs, matter, presentation);
  const isParallel = activeRuns.length >= 2;
  const hasReport = hasMatterReportContent(matter, runs, inlineReportSummary);
  const hasDiff = hasMatterDiffContent(matter);
  const diffCount = matterDiffBadgeCount(matter);

  const tabs: MatterTabItem[] = [];

  if (isParallel && !isWide) {
    tabs.push({
      id: 'runs',
      label: isZh ? '现场' : 'Runs',
      count: activeRuns.length,
    });
  }

  if (hasReport) {
    tabs.push({
      id: 'report',
      label: isZh ? '报告' : 'Report',
    });
  }

  if (hasDiff) {
    tabs.push({
      id: 'diff',
      label: isZh ? '改动' : 'Changes',
      ...(diffCount > 0 ? { count: diffCount } : {}),
    });
  }

  if (timelineCount > 0 || (!hasReport && !hasDiff)) {
    tabs.push({
      id: 'timeline',
      label: isZh ? '动态' : 'Activity',
      ...(timelineCount > 0 ? { count: timelineCount } : {}),
    });
  }

  if (!isWide) {
    tabs.push({
      id: 'details',
      label: isZh ? '详情' : 'Details',
    });
  }

  return tabs;
}

/**
 * Smart default tab selection:
 * 1. Explicit deep-link (mapping legacy `'spec'` -> `'details'`) if visible;
 * 2. Parallel active runs (`>= 2`) -> `'runs'` (or first visible left tab in wide mode);
 * 3. Dirty worktree with non-empty diff -> `'diff'`;
 * 4. Report exists -> `'report'`;
 * 5. Timeline exists -> `'timeline'` (preserves Wave D legacy no-spec straight to timeline);
 * 6. Fallback -> `'details'` or first visible tab.
 */
export function selectDefaultMatterTab(input: {
  readonly requested?: 'report' | 'spec' | 'diff' | 'timeline' | 'details' | 'runs';
  readonly tabs: readonly MatterTabItem[];
  readonly matter: Matter;
  readonly runs: readonly MatterRun[];
  readonly presentation?: MatterPresentationV1 | null;
}): MatterDetailTabId {
  const { requested, tabs, matter, runs, presentation } = input;
  const hasTab = (id: MatterDetailTabId) => tabs.some(t => t.id === id);

  if (requested) {
    const mapped: MatterDetailTabId = requested === 'spec' ? 'details' : requested;
    if (hasTab(mapped)) return mapped;
  }

  const activeRuns = selectActiveMatterRuns(runs, matter, presentation);
  if (activeRuns.length >= 2 && hasTab('runs')) {
    return 'runs';
  }

  const dirty = isDirtyWorktreeState(presentation, matter.worktreeFacts)
    || dirtyWorktreeCount(matter.worktreeFacts) > 0;
  if (dirty && hasTab('diff')) {
    return 'diff';
  }

  if (hasTab('report')) {
    return 'report';
  }

  if (hasTab('timeline')) {
    return 'timeline';
  }

  if (hasTab('details')) {
    return 'details';
  }

  return tabs[0]?.id ?? 'timeline';
}

/** Humanizes delivery contract / workspace binding without ever leaking raw enum tokens. */
export function formatDeliveryContractLabel(
  contract: string | null | undefined,
  workspaceBinding: Matter['workspaceBinding'],
  isZh: boolean,
): string | null {
  if (workspaceBinding === 'in_place') {
    return isZh ? '原地目录（非 Git）' : 'In-place directory (non-Git)';
  }
  switch (contract) {
    case 'conditional_fix':
      return isZh ? '条件修复' : 'Conditional fix';
    case 'code_patch':
      return isZh ? '代码改动' : 'Code patch';
    case 'research_report':
      return isZh ? '调研报告' : 'Research report';
    case 'verification_only':
      return isZh ? '只读核验' : 'Read-only verification';
    default:
      return workspaceBinding === 'git_worktree'
        ? (isZh ? '隔离工作树' : 'Isolated Git worktree')
        : null;
  }
}

export function formatAttentionFlagCopy(
  flag: AttentionFlag,
  isZh: boolean,
): string {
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
}

export function formatEvidenceSummaryText(
  evidenceFacts: ExecutionEvidenceFact | null | undefined,
  isZh: boolean,
): string | null {
  if (!evidenceFacts?.evidenceCaptured) return null;
  const parts: string[] = [];
  if (evidenceFacts.toolCallCount > 0) {
    parts.push(isZh ? `${evidenceFacts.toolCallCount} 次工具调用` : `${evidenceFacts.toolCallCount} tool calls`);
  }
  if (evidenceFacts.deniedToolCount > 0) {
    parts.push(isZh ? `${evidenceFacts.deniedToolCount} 项被拒` : `${evidenceFacts.deniedToolCount} denied`);
  }
  if (evidenceFacts.failedToolCount > 0) {
    parts.push(isZh ? `${evidenceFacts.failedToolCount} 项失败` : `${evidenceFacts.failedToolCount} failed`);
  }
  return parts.length > 0 ? parts.join(' · ') : null;
}

export function statusDotToneFromPresentation(
  tone: MatterPresentationTone | undefined,
  display: string,
  reviewFailed: boolean,
): 'done' | 'run' | 'warn' | 'err' | 'neutral' {
  if (tone) {
    switch (tone) {
      case 'good': return 'done';
      case 'active': return 'run';
      case 'warn': return 'warn';
      case 'danger': return 'err';
      case 'neutral': return 'neutral';
    }
  }
  if (reviewFailed || display === 'blocked' || display === 'verification_failed') return 'err';
  if (display === 'delivered') return 'done';
  if (display === 'running') return 'run';
  if (display === 'attention' || display === 'review' || display === 'waiting') return 'warn';
  return 'neutral';
}
