import type { MatterWaitLink } from './event-wait.ts';
import type { DecisionGate, GateAnswer, GateQuestion, MatterAttention } from './decision-gate.ts';
import type { AttentionFlag, ExecutionEvidenceFact, MatterPresentationV1, WorktreeFacts } from './projection.ts';
/** Rust Core project.matter.* v1, used by the trusted Desktop bridge. */
export type MatterStatus = 'pending' | 'in_progress' | 'waiting' | 'delivered' | 'cancelled';
export type MatterLifecycleState =
  | 'queued'
  | 'working'
  | 'waiting_input'
  | 'in_review'
  | 'done'
  | 'cancelled';
export type MatterWaitingOn = 'target_repository' | 'parent_bot' | 'owner' | 'external';
export type MatterArtifactPointer = {
  kind: string;
  relativePath: string;
  sha256: string;
  bytes: number;
  version: number;
  runId?: string;
  createdAt: string;
};
export type MatterDiffSummary = {
  diffStatus: string;
  filesChanged: number;
  insertions: number;
  deletions: number;
  truncated: boolean;
  diffPath?: string;
};
export type MatterWaitInput = { reason: string; wakeSource?: string | null; externalRef?: string | null };
export type MatterWaitState = MatterWaitInput & { since: string };
export type MatterExternalLinkInput = {
  kind: 'pr' | 'ci' | 'wait' | 'issue' | 'deliverable' | 'url';
  label: string;
  url: string;
  state: string;
};
export type MatterExternalLink = MatterExternalLinkInput & { updatedAt: string };
export type MatterClosingBlocker =
  | { kind: 'external_wait'; reason: string }
  | { kind: 'active_run'; sessionId: string; followUpEpoch: number; state: string }
  | { kind: 'pending_settlement' | 'pending_approval' | 'missing_acceptance' }
  | { kind: 'pending_decision'; requestId: string }
  | { kind: 'unmet_criterion'; criterionId: string; text: string };
export type MatterGroup = 'needsYou' | 'active' | 'delivered' | 'cancelled';
export type MatterCriterion = { id: string; text: string; status?: 'open' | 'met' | 'waived'; waiverReceiptRef?: string };
export type MatterBrief = { title: string; goal: string; constraints?: readonly string[]; doneMeans: string | readonly MatterCriterion[] };
export type MatterSource = { kind: string; ref?: string };
export type MatterOrigin =
  | { originKind?: 'bot_chat'; chatId?: string; messageId?: string; validity: 'available' | 'unavailable'; reasonCode?: string }
  | { originKind: 'group_chat'; originGroupChatId: string; originMessageId: string; workspaceId: string; validity: 'available' }
  | { originKind: 'group_chat'; validity: 'unavailable'; reasonCode: string };
export type MatterRunRef = { matterId: string; sessionId: string; followUpEpoch: number };
export type MatterOwner = { matterId: string; matterNumber?: number; followUpEpoch: number; runAvailable: boolean };
export type MatterResultVersion = Omit<MatterRunRef, 'matterId'> & { resultRevision: string };
export type MatterReviewCandidate = MatterResultVersion
  | { kind: 'direct'; evidenceRefs: readonly string[] }
  | { kind: 'waivers' };
export type MatterCriterionReview = {
  criterionId: string;
  status: 'met' | 'open' | 'waived';
  evidenceRefs: readonly string[];
  summary: string;
  waiverReceiptRef?: string;
};
export type MatterReviewRequest = { candidate: MatterReviewCandidate; criteria: readonly MatterCriterionReview[] };
export type MatterReview = MatterReviewRequest & {
  reviewId: string;
  briefRevision: number;
  candidateVersion: unknown;
  reviewedAt: string;
  reviewedBy: string;
  remainingCriteria?: number;
  candidateAvailable?: boolean;
};
export type MatterDeliverableKind = 'worktree' | 'branch' | 'commit' | 'diff' | 'pr' | 'file' | 'screenshot' | 'evidence';
export type MatterDeliverable = {
  deliverableId: string;
  kind: MatterDeliverableKind;
  label: string;
  sourceRef: Readonly<Record<string, unknown>>;
  candidateVersion: string | number | null;
  runRef: MatterRunRef | null;
  validity: 'available' | 'unavailable' | 'changed' | 'restricted' | 'pending';
  reasonCode?: string | null;
};
export type MatterActions = Readonly<Record<'send' | 'comment' | 'answer' | 'export' | 'cancel' | 'reopen', boolean>>;
export type MatterReviewPhase = 'submitting' | 'verifying' | 'awaiting_review' | 'reviewing'
  | 'awaiting_confirmation' | 'needs_owner_decision' | 'revision_requested' | 'delivered' | 'review_failed' | 'accepted';
type CandidateIdentity = { runId: string; followUpEpoch: number; resultRevision: string; briefRevision: number };
export type MatterCandidateReview = {
  candidate?: CandidateIdentity;
  phase: MatterReviewPhase;
  startedAt?: string | null;
  verification?: string | null;
  leadSummary?: string;
  reasonCode?: string | null;
  replyMessageId?: string;
  activitySeq?: number | null;
};
export type MatterCandidateReviewReceipt = Partial<CandidateIdentity> & {
  matterId: string;
  number: number;
  title: string;
  disposition: 'awaiting_confirmation' | 'needs_owner_decision' | 'review_failed';
  verification?: string;
  changedFileCount?: number;
  reportBytes?: number;
  leadSummary?: string;
  reasonCode?: string;
  decisionOptions?: readonly string[];
  mainTreeDirty?: boolean;
};

export type MatterSummary = {
  updatedAt?: string;
  decisionQuestion?: string;
  finalizationState?: { kind: 'running' | 'queued' | 'exhausted'; canRetry: boolean };
  waitLinks?: readonly MatterWaitLink[];
  openGate?: DecisionGate;
  lastGate?: DecisionGate;
  attention?: MatterAttention;
  matterId: string;
  number: number;
  title: string;
  status: MatterStatus;
  needsYou: boolean;
  revision: number;
  briefRevision: number;
  waitReason: string | null;
  cancelReason: string | null;
  cancelSettling: boolean;
  lastEffectiveChangeAt: string;
  /** Unresolved decision on the list row. Absent on older projections. */
  pendingDecision?: boolean;
  /** Runs recorded for this Matter. Absent means the row did not carry a count, which displays as not started. */
  runCount?: number;
  /** Newest run host status. Runs are listed newest first when the full run list is present. */
  latestRunHostStatus?: string | null;
  candidateReview?: MatterCandidateReview | null;
  /** Derived by the host from the dossier, runs, and open collaboration events. */
  lifecycleState?: MatterLifecycleState;
  waitingOn?: MatterWaitingOn;
  artifacts?: readonly MatterArtifactPointer[];
  specArtifact?: MatterArtifactPointer;
  latestReportArtifact?: MatterArtifactPointer;
  latestDiffArtifact?: MatterArtifactPointer;
  diffSummary?: MatterDiffSummary;
  latestSeq?: number;
  /** Single source of truth for display across all 12 product surfaces (ADR 164). */
  presentation?: MatterPresentationV1;
  workspaceBinding?: 'in_place' | 'git_worktree';
  legacyCompat?: boolean;
  evidenceFacts?: ExecutionEvidenceFact;
  worktreeFacts?: WorktreeFacts;
  attentionFlags?: readonly AttentionFlag[];
};
export type MatterReadArtifactParams = {
  workspaceId: string;
  matterId: string;
  relativePath: string;
  offset?: number;
  maxBytes?: number;
  version?: 1;
};
export type MatterEventsParams = {
  workspaceId: string;
  matterId: string;
  afterSeq?: number;
  limit?: number;
  version?: 1;
};
export type MatterRequestRevisionParams = {
  workspaceId: string;
  matterId: string;
  expectedRevision: number;
  body: string;
  mustFix?: readonly string[];
  operationId: string;
  version?: 1;
};
export type MatterArtifactRead = {
  matterId: string;
  relativePath: string;
  offset: number;
  totalBytes: number;
  sha256?: string | null;
  text?: string | null;
  truncated: boolean;
};
export type MatterCollaborationEvent = {
  seq: number;
  eventId: string;
  kind: string;
  authorRole: string;
  authorId?: string | null;
  runId?: string | null;
  replyTo?: string | null;
  blocking?: boolean;
  body: string;
  payload?: Record<string, unknown>;
  artifactPath?: string | null;
  artifactSha256?: string | null;
  createdAt: string;
};
export type MatterEventsRead = {
  matterId: string;
  latestSeq: number;
  lifecycleState?: MatterLifecycleState | null;
  events: readonly MatterCollaborationEvent[];
};
export type MatterRevisionReceipt = {
  deduped: boolean;
  matterId: string;
  eventId?: string;
  seq?: number;
  lifecycleState?: MatterLifecycleState | null;
  waitingOn?: MatterWaitingOn | null;
  revision: number;
};
export type MatterDecisionDraft = {
  context: string;
  question: string;
  options: readonly { id: string; label: string; summary?: string; recommended?: boolean }[];
  approveDoneMeans?: MatterBrief['doneMeans'];
};
export type MatterDecision = MatterDecisionDraft & {
  requestId: string;
  coordinationRevision?: number;
  allowFreeText?: boolean;
  answerText?: string;
  answerOptionId?: string;
  answerReceiptId?: string;
  backfeedState?: string;
};
export type MatterGit = { clean?: boolean; headSha?: string; filesChanged?: number; repo: string | null; baseBranch: string | null; baseSha: string | null; taskBranch: string | null; isolation: string | null };
export type MatterArtifact = { kind?: string; ref?: string; path?: string; title?: string; label?: string };
export type MatterDelivery = {
  summary: string;
  deliveredAt: string;
  git?: MatterGit | null;
  evidenceRefs?: readonly string[];
  artifacts?: readonly MatterArtifact[];
  review?: MatterReview;
  deliverables?: readonly MatterDeliverable[];
};
export type Matter = MatterBrief & Omit<MatterSummary, 'waitReason'> & {
  origin: MatterSource;
  originChatId?: string;
  originMessageId?: string;
  source?: MatterOrigin | null;
  review?: MatterReview;
  actions?: MatterActions;
  deliverables?: readonly MatterDeliverable[];
  waiting?: { reason: string; source: MatterSource } | null;
  waitingOn?: MatterWaitState | null;
  externalLinks?: readonly MatterExternalLink[];
  needsYouDecision?: MatterDecision | null;
  delivery?: MatterDelivery | null;
  deliveryHistory: readonly MatterDelivery[];
  historyWithheld?: boolean;
};
export type WorkerEvent =
  | { readonly kind: 'text'; readonly preview: string }
  | { readonly kind: 'tool'; readonly stepId: string; readonly name: string; readonly state: 'running' | 'completed' | 'failed' }
  | { readonly kind: 'approval'; readonly approvalId: string };
export type MatterFailureStage = 'preflight' | 'launch' | 'execution' | 'verification' | 'cancelled' | 'outcome_unknown';
export type MatterWorkerDenial = {
  readonly denialReasonCode: string;
  readonly deniedTool: string;
};
export type MatterRunFailure = {
  readonly workerDenial?: MatterWorkerDenial;
  readonly failureStage?: MatterFailureStage;
  readonly failureCode?: string | null;
  readonly failureReasonCode?: string;
  readonly deliveryReasonCode?: string;
  readonly deliveryReportBytes?: number;
  readonly failureSummary?: string;
  readonly failureDetail?: string;
};
/** A persisted host notification. Only a committed thread reply supplies the optional conclusion. */
export type MatterVerificationReceipt = {
  matterId: string; number: number; title: string;
  sessionId: string; followUpEpoch: number; resultRevision: string; briefRevision: number;
  noCodeChanges: boolean; replyMessageId?: string; summary?: string;
};

export type MatterRunFailureReceipt = MatterRunFailure & {
  readonly matterId: string;
  readonly number: number;
  readonly title: string;
  readonly transition: 'failed' | 'blocked' | 'outcome_unknown';
};

export type SemanticVerification =
  | { state: 'passed' }
  | { state: 'rejected'; failed_criteria: string[]; missing_evidence: string[]; summary: string; risks: string[] }
  | { state: 'infra_unavailable'; stage: string; error_code: string; retryable: boolean; sanitized_detail: string }
  | { state: 'skipped'; reason: string };
export type VerificationV2 = {
  revision: string;
  execution_status: 'queued' | 'running' | 'completed' | 'failed' | 'cancelled' | 'interrupted';
  delivery_validity: 'valid' | 'incomplete' | 'error_stub_rejected' | 'missing';
  deterministic_gate: { state: 'passed' | 'pending' } | { state: 'blocked'; codes: string[] };
  semantic_verification: SemanticVerification | null;
};

export const WORKTREE_GATE_CODES = ['invalid_or_dirty_commit', 'no_code_changes', 'dirty_worktree', 'invalid_worktree_binding'] as const;
export type WorktreeGateCode = typeof WORKTREE_GATE_CODES[number];

/** Display-only interpretation of pre-split evidence. Never changes the gate verdict. */
export function worktreeGateReason(code: string, git?: MatterGit | null): WorktreeGateCode | undefined {
  if (code === 'invalid_or_dirty_commit' && git?.clean === true && git.baseSha && git.baseSha === git.headSha && git.filesChanged === 0) {
    return 'no_code_changes';
  }
  return WORKTREE_GATE_CODES.find(known => known === code);
}

export type FinalizationIdentity = { sessionId: string; followUpEpoch: number; resultRevision: string; outboxId: number; manualRetries: number };
type ExhaustedWake = FinalizationIdentity & { attempts: number; lastErrorCode: string; lastAttemptAt: number; canRetry: boolean };
export type FinalizationState = FinalizationIdentity & (
  | ({ kind: 'exhausted' } & ExhaustedWake)
  | { kind: 'queued' | 'running'; attempts: number; nextAttemptAt: number | null; lastErrorCode?: string; startedAt?: string }
  | { kind: 'completed'; replyMessageId: string; summary: string; completedAt: string }
  | { kind: 'superseded'; bySessionId: string; latestHostStatus: string; latestFailureCode: string | null }
);
export type MatterRun = MatterRunFailure & {
  reportPath?: string;
  exhaustedWake?: ExhaustedWake;
  finalizationState?: FinalizationState;
  verificationV2?: VerificationV2;
  deliveryValidity?: string;
  legacyVerification?: SemanticVerification;
  readonly engine?: string;
  readonly model?: string;
  readonly effort?: string;
  readonly runtimeIdentity?: import('./project.ts').RuntimeFrozenIdentity;
  readonly attemptId?: string;
  readonly workerEvents?: readonly WorkerEvent[];
  sessionId: string;
  planId?: string;
  followUpEpoch: number;
  role: string;
  state: string;
  hostStatus?: string;
  executionMode?: string;
  git?: MatterGit | null;
  deliveryBinding?: import('./delegation.ts').WorkSessionDeliveryBinding;
  liveIsolationLost?: boolean;
  briefRevision?: number | null;
  resultRevision?: string;
  startedAt?: string | null;
  endedAt?: string | null;
  updatedAt?: string | null;
  evidenceRefs?: readonly string[];
  acceptance?: { acceptedAt: string; acceptedBy: string; resultRevision?: string } | null;
};
export type MatterActivity = {
  activityId: string;
  seq: number;
  kind: string;
  actorKind: string;
  body: string;
  payload: Record<string, unknown>;
  createdAt: string;
};
export type MatterActivityPage = {
  items: readonly MatterActivity[];
  snapshotSeq: number;
  throughSeq: number;
  nextCursor: string | null;
  hasMore: boolean;
  watermarks: { thread: number; coordination: number };
};
export type MatterChanged = { workspaceId: string; matterId: string; revision: number };
export type MatterListPage = { limit?: number; deliveredLimit?: number } & Partial<Record<`${MatterGroup}Cursor`, string>>;
export type MatterDetailPage = { activityLimit?: number; runOffset?: number; runLimit?: number }
  & ({ afterSeq?: number; activityCursor?: never } | { activityCursor: string; afterSeq?: never });
type Scope = { workspaceId: string; version?: 1 };
type Write = Scope & { operationId: string };
type Target = { matterId: string };
type CAS = { revision: number; briefRevision?: number };
type Answer = { decisionRevision?: number } & ({ requestId: string; decisionId?: never } | { decisionId: string; requestId?: never }) & ({ optionId: string; text?: never } | { text: string; optionId?: never });
type Patch = {
  brief?: MatterBrief;
  status?: MatterStatus;
  waiting?: { reason: string; source: MatterSource & { ref: string } };
  decision?: MatterDecisionDraft;
  userReceiptRef?: string;
  review?: MatterReviewRequest;
  linkPr?: { reviewId: string; evidenceRef: string };
  delivery?: { summary: string; reviewId: string }
    | { summary: string; sessionId?: string; followUpEpoch?: number };

};
export type MatterList = Record<MatterGroup, readonly MatterSummary[]> & Record<`${MatterGroup}Cursor`, string | null>
  & { activeCount: number; cancelledCount: number };
export type MatterDetail = { matter: Matter; activities: readonly MatterActivity[]; runs: readonly MatterRun[];
  activityPage: MatterActivityPage;
  lastActivitySeq: number;
  nextActivitySeq: number | null; nextRunOffset: number | null };
type Receipt = Target & CAS & { number: number; status: MatterStatus; seq?: number; activityId?: string; reviewId?: string | null; closingBlockers?: readonly MatterClosingBlocker[]; cancelSettling?: boolean };
interface MatterRequests {
  list: Scope & { page?: MatterListPage };
  get: Scope & Target & { page?: MatterDetailPage };
  create: Write & { brief: MatterBrief };
  update: Write & Target & CAS & { patch: Patch };
  comment: Write & Target & { body: string };
  ask_gate: Write & Target & { version: 1; revision: number; contextMd: string; questions: readonly GateQuestion[] };
  answer_gate: Write & Target & { version: 1; gateId: string; expectedVersion: number; expectedMatterVersion: number; answers: readonly GateAnswer[] };
  answer_decision: Write & Target & CAS & { answer: Answer };
  reopen: Write & Target & CAS & { reason: string };
  cancel: Write & Target & CAS & { reason: string };
  set_waiting: Write & Target & CAS & { waitingOn: MatterWaitInput | null };
  link_external: Write & Target & CAS & { link: MatterExternalLinkInput };
  close_preview: Scope & Target;
  handoff_runtime_preview: Scope & Target & { targetRuntime: import('./project.ts').WorkerRuntimeSpec };
  close: Write & Target & CAS & { summary?: string } & ({ force?: false } | { force: true; forceReason: string; reconcileUnknown?: boolean });
  retry_finalization: Write & Target & FinalizationIdentity;
  force_close: Write & Target & CAS & { forceReason: string; reconcileUnknown?: boolean };
  handoff_runtime: Scope & Target & {
    targetRuntime: import('./project.ts').WorkerRuntimeSpec;
    instruction?: string;
    operationId?: string;
    previewToken?: string;
  };
  claim_session: Write & { claim: { sessionId: string } & ({ brief: MatterBrief } | (Target & Pick<CAS, 'revision'>)) };
  export_markdown: Scope & Target;
  resolve_deliverable: Scope & Target & { deliverableId: string };
  read_artifact: MatterReadArtifactParams;
  events: MatterEventsParams;
  request_revision: MatterRequestRevisionParams;
}
type GateReceipt = Receipt & { gate: DecisionGate; operationId: string; replayed: boolean };
type ReadResults = {
  ask_gate: GateReceipt;
  answer_gate: GateReceipt;
  list: MatterList;
  get: MatterDetail;
  export_markdown: Target & { markdown: string };
  resolve_deliverable: { deliverable: MatterDeliverable; path?: string; text?: string; dataUrl?: string; url?: string };
  retry_finalization: Target & { claimed: boolean; revision: number; conflict?: 'pending_thread_input' };
  read_artifact: MatterArtifactRead;
  events: MatterEventsRead;
  request_revision: MatterRevisionReceipt;
  close_preview: Target & CAS & { closingBlockers: readonly MatterClosingBlocker[] };
  handoff_runtime_preview: Target & Pick<CAS, 'revision'> & {
    previewToken: string;
    handoffPackBytes: number;
    pack: import('./project.ts').ContextHandoffPack;
  };
  handoff_runtime: Receipt & { runId: string; attemptId: string; handoffPackBytes: number; run: MatterRun };
};
type MatterFailure = { ok: false; details?: { gateId?: string; currentVersion?: number; currentMatterVersion?: number; status?: string }; code: string; revision?: number; briefRevision?: number; closingBlockers?: readonly MatterClosingBlocker[] };
export type MatterResult<K extends keyof MatterRequests> = MatterFailure
  | ({ ok: true; version: 1 } & (K extends keyof ReadResults ? ReadResults[K] : Receipt));
export type ProjectMatterRpc = <K extends keyof MatterRequests>(
  request: MatterRequests[K] & { method: K },
) => Promise<MatterResult<K>>;
