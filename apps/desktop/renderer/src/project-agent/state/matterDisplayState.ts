import type { TranslationKey } from '@peer-agent/i18n';
import type { MatterLifecycleState, MatterStatus, MatterWaitingOn } from '@peer-agent/protocol';

/** One display vocabulary for every Matter surface. Domain status stays on the document. */
export type MatterDisplayState =
  | 'attention'
  | 'running'
  | 'review'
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
  readonly runs?: readonly { readonly hostStatus?: string | null; readonly state?: string | null }[];
  readonly lifecycleState?: MatterLifecycleState;
  readonly waitingOn?: unknown;
};

const KEYS: Record<MatterDisplayState, TranslationKey> = {
  attention: 'projectAgent.workPanel.matter.attention',
  running: 'projectAgent.workPanel.matter.running',
  review: 'projectAgent.workPanel.matter.review',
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
  return value === 'owner' || value === 'parent_bot' || value === 'external' ? value : undefined;
}

export function lifecycleDisplayState(state: MatterLifecycleState, waitingOn?: MatterWaitingOn): MatterDisplayState {
  if (state === 'waiting_input' && waitingOn === 'owner') return 'attention';
  return LIFECYCLE_DISPLAY[state];
}

export type MatterPresentation = {
  readonly display: MatterDisplayState;
  readonly labelKey: TranslationKey;
  readonly hintKey?: TranslationKey;
  readonly lifecycle?: MatterLifecycleState;
};

export function matterPresentation(matter: MatterDisplayInput): MatterPresentation {
  const display = deriveMatterDisplayState(matter);
  if (!isMatterLifecycleState(matter.lifecycleState)) return { display, labelKey: matterDisplayKey(display) };
  const waiting = collaborationWaitingOn(matter.waitingOn);
  return {
    display,
    lifecycle: matter.lifecycleState,
    labelKey: LIFECYCLE_KEYS[matter.lifecycleState],
    hintKey: matter.lifecycleState === 'waiting_input' && waiting ? WAIT_KEYS[waiting] : undefined,
  };
}

function failedHost(value: string | null | undefined): boolean {
  return value === 'failed' || value === 'verification_failed' || value === 'blocked';
}

function unresolvedDecision(matter: MatterDisplayInput): boolean {
  if (matter.pendingDecision) return true;
  const decision = matter.needsYouDecision;
  return Boolean(decision?.requestId && !decision.answerReceiptId && decision.settledAt == null);
}

/**
 * Terminals first, then a person, then a live run, then a real external wait.
 * `pending` is not a wait: a finished run is review or blocked, and a draft with no run is idle.
 * The latest run is `runs[0]` because the host lists runs newest first.
 */
export function deriveMatterDisplayState(matter: MatterDisplayInput): MatterDisplayState {
  if (isMatterLifecycleState(matter.lifecycleState)) {
    return lifecycleDisplayState(matter.lifecycleState, collaborationWaitingOn(matter.waitingOn));
  }
  if (matter.status === 'delivered') return 'delivered';
  if (matter.status === 'cancelled') return 'cancelled';
  if (matter.needsYou || unresolvedDecision(matter)) return 'attention';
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
