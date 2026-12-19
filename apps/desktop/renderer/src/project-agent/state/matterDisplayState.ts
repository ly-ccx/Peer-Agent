import type { I18nRuntime, TranslationKey } from '@peer-agent/i18n';
import type {
  MatterCandidateReview,
  MatterLifecycleState,
  MatterPresentationPhase,
  MatterPresentationTone,
  MatterPresentationV1,
  MatterReviewPhase,
  MatterRun,
  MatterStatus,
  MatterWaitingOn,
  ProjectionDisplay,
} from '@peer-agent/protocol';

/** One display vocabulary for every Matter surface. Domain status stays on the document. */
export type MatterDisplayState =
  | 'attention'
  | 'running'
  | 'review'
  | 'verification_failed'
  | 'blocked'
  | 'waiting'
  | 'idle'
  | 'delivered'
  | 'cancelled';

export type MatterDisplayInput = {
  readonly status: MatterStatus;
  readonly needsYou?: boolean;
  readonly pendingDecision?: boolean;
  readonly needsYouDecision?: {
    readonly requestId?: string;
    readonly answerReceiptId?: string;
    readonly settledAt?: string | null;
  } | null;
  readonly runCount?: number;
  readonly latestRunHostStatus?: string | null;
  readonly runs?: readonly {
    readonly hostStatus?: string | null;
    readonly state?: string | null;
    readonly followUp?: { readonly reason?: string | null } | null;
  }[];
  readonly workSessions?: readonly {
    readonly status?: string | null;
    readonly followUp?: { readonly reason?: string | null } | null;
  }[];
  readonly lifecycleState?: MatterLifecycleState;
  readonly waitingOn?: unknown;
  readonly candidateReview?: MatterCandidateReview | null;
  readonly presentation?: MatterPresentationV1 | null;
};

const KEYS: Record<MatterDisplayState, TranslationKey> = {
  attention: 'projectAgent.workPanel.matter.attention',
  running: 'projectAgent.workPanel.matter.running',
  review: 'projectAgent.workPanel.matter.review',
  verification_failed: 'projectAgent.workPanel.matter.verificationFailed',
  blocked: 'projectAgent.workPanel.matter.blocked',
  waiting: 'projectAgent.workPanel.matter.waiting',
  idle: 'projectAgent.workPanel.matter.idle',
  delivered: 'projectAgent.workPanel.matter.delivered',
  cancelled: 'projectAgent.workPanel.matter.cancelled',
};

export function matterDisplayKey(state: MatterDisplayState): TranslationKey {
  return KEYS[state];
}

const LIFECYCLE_STATES = new Set<MatterLifecycleState>([
  'queued', 'working', 'waiting_input', 'in_review', 'done', 'cancelled',
]);

const LIFECYCLE_KEYS: Record<MatterLifecycleState, TranslationKey> = {
  queued: 'projectAgent.workPanel.lifecycle.queued',
  working: 'projectAgent.workPanel.lifecycle.working',
  waiting_input: 'projectAgent.workPanel.lifecycle.waiting_input',
  in_review: 'projectAgent.workPanel.lifecycle.in_review',
  done: 'projectAgent.workPanel.lifecycle.done',
  cancelled: 'projectAgent.workPanel.lifecycle.cancelled',
};

const WAIT_KEYS: Record<MatterWaitingOn, TranslationKey> = {
  owner: 'projectAgent.workPanel.lifecycle.wait.owner',
  target_repository: 'projectAgent.workPanel.lifecycle.wait.target_repository',
  parent_bot: 'projectAgent.workPanel.lifecycle.wait.parent_bot',
  external: 'projectAgent.workPanel.lifecycle.wait.external',
};

const LIFECYCLE_DISPLAY: Record<MatterLifecycleState, MatterDisplayState> = {
  queued: 'idle',
  working: 'running',
  waiting_input: 'waiting',
  in_review: 'review',
  done: 'delivered',
  cancelled: 'cancelled',
};

export function isMatterLifecycleState(value: unknown): value is MatterLifecycleState {
  return typeof value === 'string' && LIFECYCLE_STATES.has(value as MatterLifecycleState);
}

/** Collaboration wait is a role. The older dossier wait is an object and stays out of this hint. */
export function collaborationWaitingOn(value: unknown): MatterWaitingOn | undefined {
  return value === 'target_repository' || value === 'owner' || value === 'parent_bot' || value === 'external' ? value : undefined;
}

export function lifecycleDisplayState(state: MatterLifecycleState, waitingOn?: MatterWaitingOn): MatterDisplayState {
  if (state === 'waiting_input' && waitingOn === 'owner') return 'attention';
  return LIFECYCLE_DISPLAY[state];
}

export type MatterPresentation = {
  readonly display: MatterDisplayState;
  readonly labelKey: TranslationKey;
  readonly badgeLabel?: ProjectionDisplay;
  readonly detailLine?: ProjectionDisplay;
  readonly tone?: MatterPresentationTone;
  readonly phase?: MatterPresentationPhase;
  readonly durationMs?: number;
  readonly presentationV1?: MatterPresentationV1;
  readonly hintKey?: TranslationKey;
  readonly lifecycle?: MatterLifecycleState;
  readonly reviewPhase?: MatterReviewPhase;
};

export function presentationPhaseToDisplay(phase: MatterPresentationPhase): MatterDisplayState {
  switch (phase) {
    case 'queued': return 'idle';
    case 'running': return 'running';
    case 'settling': return 'review';
    case 'needs_user':
    case 'effect_unknown': return 'attention';
    case 'done': return 'delivered';
    case 'failed': return 'blocked';
    case 'cancelled': return 'cancelled';
  }
}

export function resolvePresentationText(
  presented: MatterPresentation,
  i18n: Pick<I18nRuntime, 't' | 'locale'>,
): string {
  if (presented.badgeLabel) {
    return presented.badgeLabel[i18n.locale.startsWith('zh') ? 'zh' : 'en'];
  }
  return i18n.t(presented.labelKey);
}

const ACTIVE_REVIEW_PHASES = new Set<MatterReviewPhase>(['reviewing', 'verifying', 'submitting']);

export function isActiveReviewPhase(phase: MatterReviewPhase | null | undefined): boolean {
  return Boolean(phase && ACTIVE_REVIEW_PHASES.has(phase));
}

export function isActiveMatterStatus(
  display: MatterDisplayState | string | null | undefined,
  reviewPhase?: MatterReviewPhase | null,
): boolean {
  if (display === 'delivered' || display === 'cancelled' || display === 'verification_failed' || display === 'blocked') {
    return false;
  }
  return display === 'running' || isActiveReviewPhase(reviewPhase);
}

const REVIEW_KEYS: Partial<Record<MatterReviewPhase, TranslationKey>> = {
  submitting: 'projectAgent.matterReview.submitting',
  verifying: 'projectAgent.matterReview.verifying',
  awaiting_review: 'projectAgent.matterReview.awaitingReview',
  reviewing: 'projectAgent.matterReview.reviewing',
  awaiting_confirmation: 'projectAgent.matterReview.awaitingConfirmation',
  needs_owner_decision: 'projectAgent.matterReview.needsDecision',
  review_failed: 'projectAgent.matterReview.failed',
};

export function matterPresentation(matter: MatterDisplayInput): MatterPresentation {
  // ADR 164 §5.2: Backend MatterPresentationV1 is the single source of truth.
  if (matter.presentation) {
    const pres = matter.presentation;
    const display = presentationPhaseToDisplay(pres.phase);
    return {
      display,
      labelKey: matterDisplayKey(display),
      badgeLabel: pres.badgeLabel,
      ...(pres.detailLine ? { detailLine: pres.detailLine } : {}),
      tone: pres.tone,
      phase: pres.phase,
      ...(pres.durationMs !== undefined ? { durationMs: pres.durationMs } : {}),
      presentationV1: pres,
      lifecycle: matter.lifecycleState,
    };
  }
  const display = deriveMatterDisplayState(matter);
  const phase = matter.candidateReview?.phase;
  const reviewPhase = phase && display !== 'delivered' && display !== 'cancelled' && display !== 'verification_failed'
    ? phase
    : undefined;
  const reviewLabel = reviewPhase && REVIEW_KEYS[reviewPhase];
  if (reviewLabel) {
    return { display, labelKey: reviewLabel, lifecycle: matter.lifecycleState, reviewPhase };
  }
  if (!isMatterLifecycleState(matter.lifecycleState)) {
    return { display, labelKey: matterDisplayKey(display), ...(reviewPhase ? { reviewPhase } : {}) };
  }
  const waiting = collaborationWaitingOn(matter.waitingOn);
  if (matter.lifecycleState === 'waiting_input' && waiting === 'target_repository') {
    return { display, labelKey: WAIT_KEYS.target_repository, lifecycle: matter.lifecycleState };
  }
  const unstarted = matter.lifecycleState === 'queued' && isUnstartedMatterDraft(matter);
  const labelKey = display === 'verification_failed' ? matterDisplayKey('verification_failed')
    : display === 'blocked' ? matterDisplayKey('blocked')
    : unstarted ? matterDisplayKey('idle')
    : display === 'attention' ? matterDisplayKey('attention')
    : display === 'review' && matter.lifecycleState !== 'in_review' ? matterDisplayKey('review')
    : LIFECYCLE_KEYS[matter.lifecycleState];
  return {
    display,
    lifecycle: matter.lifecycleState,
    labelKey,
    ...(reviewPhase ? { reviewPhase } : {}),
    hintKey: display !== 'verification_failed' && display !== 'blocked' && display !== 'attention' && matter.lifecycleState === 'waiting_input' && waiting ? WAIT_KEYS[waiting] : undefined,
  };
}

function failedHost(value: string | null | undefined): boolean {
  return value === 'failed' || value === 'verification_failed' || value === 'blocked'
    || value === 'unknown' || value === 'interrupted' || value === 'awaiting_outcome';
}

export function latestMatterRunFailure(
  matter: Pick<MatterDisplayInput, 'status' | 'lifecycleState'>,
  runs: readonly MatterRun[],
): MatterRun | undefined {
  if (matter.status === 'delivered' || matter.status === 'cancelled'
    || matter.lifecycleState === 'done' || matter.lifecycleState === 'cancelled') return undefined;
  const latest = runs[0];
  if (!latest || ['running', 'queued', 'starting', 'verifying', 'result_ready', 'accepted', 'cancelled', 'superseded']
    .includes(latest.hostStatus ?? latest.state)) return undefined;
  return failedHost(latest.hostStatus) || failedHost(latest.state) ? latest : undefined;
}

function verificationFailedValue(value: string | null | undefined): boolean {
  return value === 'verification_failed';
}

function sessionVerificationFailed(session: {
  readonly status?: string | null;
  readonly followUp?: { readonly reason?: string | null } | null;
} | undefined): boolean {
  if (!session) return false;
  if (session.status === 'accepted' || session.status === 'cancelled' || session.status === 'superseded') return false;
  return session.status === 'verification_failed' || session.followUp?.reason === 'verification_failed';
}

function hostVerificationFailed(matter: MatterDisplayInput): boolean {
  if (verificationFailedValue(matter.latestRunHostStatus)) return true;
  const latestRun = matter.runs?.[0];
  if (verificationFailedValue(latestRun?.hostStatus) || verificationFailedValue(latestRun?.state)) return true;
  if (latestRun?.followUp?.reason === 'verification_failed') return true;
  return Boolean(matter.workSessions?.some(sessionVerificationFailed));
}

function unresolvedDecision(matter: MatterDisplayInput): boolean {
  if (matter.pendingDecision) return true;
  const decision = matter.needsYouDecision;
  return Boolean(decision?.requestId && !decision.answerReceiptId && decision.settledAt == null);
}

function recordedRunCount(matter: MatterDisplayInput): number {
  return matter.runCount ?? matter.runs?.length ?? 0;
}

function latestSignal(matter: MatterDisplayInput): string | null {
  return matter.latestRunHostStatus ?? matter.runs?.[0]?.hostStatus ?? matter.runs?.[0]?.state ?? null;
}

function hostReady(matter: MatterDisplayInput): boolean {
  return matter.latestRunHostStatus === 'result_ready' || matter.runs?.[0]?.hostStatus === 'result_ready';
}

function hostFailed(matter: MatterDisplayInput): boolean {
  if (failedHost(matter.latestRunHostStatus) || failedHost(matter.runs?.[0]?.hostStatus) || failedHost(matter.runs?.[0]?.state)) return true;
  return (matter.runs?.length ?? 0) > 0 && matter.runs!.every(run => failedHost(run.hostStatus ?? run.state));
}

/** A pending Matter with no run and no open decision has not started. */
function isUnstartedMatterDraft(matter: MatterDisplayInput): boolean {
  if (matter.needsYou || unresolvedDecision(matter)) return false;
  if (matter.status !== 'pending') return false;
  return recordedRunCount(matter) === 0 && !latestSignal(matter);
}

/**
 * Terminals first, then a person, then a live run, then a real external wait.
 * `pending` is not a wait: a finished run is review or blocked, and a draft with no run is idle.
 * A failed host is blocked even when an older lifecycle projection still says working.
 * The latest run is `runs[0]` because the host lists runs newest first.
 */
export function deriveMatterDisplayState(matter: MatterDisplayInput): MatterDisplayState {
  if (matter.presentation) {
    return presentationPhaseToDisplay(matter.presentation.phase);
  }
  if (isMatterLifecycleState(matter.lifecycleState)) {
    const waiting = collaborationWaitingOn(matter.waitingOn);
    if (matter.lifecycleState === 'done' || matter.lifecycleState === 'cancelled') {
      return lifecycleDisplayState(matter.lifecycleState, waiting);
    }
    if (matter.lifecycleState === 'waiting_input' && (waiting === 'target_repository' || waiting === 'parent_bot' || waiting === 'external')) return 'waiting';
    const person = Boolean(matter.needsYou || unresolvedDecision(matter));
    if (matter.lifecycleState === 'waiting_input' && waiting === 'owner' && (person || !hostFailed(matter))) return 'attention';
    if (hostVerificationFailed(matter)) return 'verification_failed';
    if (matter.lifecycleState === 'in_review') return 'review';
    if (hostReady(matter) && waiting !== 'owner') return 'review';
    if (hostFailed(matter)) return 'blocked';
    if (matter.lifecycleState === 'queued' && isUnstartedMatterDraft(matter)) return 'idle';
    return lifecycleDisplayState(matter.lifecycleState, waiting);
  }
  if (matter.status === 'delivered') return 'delivered';
  if (matter.status === 'cancelled') return 'cancelled';
  if (matter.needsYou || unresolvedDecision(matter)) return 'attention';
  if (hostVerificationFailed(matter)) return 'verification_failed';
  if (hostReady(matter) && collaborationWaitingOn(matter.waitingOn) !== 'owner') return 'review';
  if (hostFailed(matter)) return 'blocked';
  if (matter.status === 'in_progress') return 'running';
  if (matter.status === 'waiting') return 'waiting';
  const runCount = matter.runCount ?? matter.runs?.length ?? 0;
  const latest = matter.latestRunHostStatus ?? matter.runs?.[0]?.hostStatus ?? matter.runs?.[0]?.state ?? null;
  if (matter.status !== 'pending' || runCount === 0) return 'idle';
  if (latest === 'result_ready') return 'review';
  const everyRunFailed = (matter.runs?.length ?? 0) > 0
    && matter.runs!.every(run => failedHost(run.hostStatus ?? run.state));
  if (failedHost(latest) || everyRunFailed) return 'blocked';
  return 'running';
}
