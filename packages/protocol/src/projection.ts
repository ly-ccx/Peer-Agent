type Guard<T> = (v: unknown) => v is T;
type Infer<G> = G extends Guard<infer T> ? T : never;
const str = (v: unknown): v is string => typeof v === 'string';
const ref = (v: unknown): v is string => str(v) && /^[A-Za-z0-9_-]{1,96}$/.test(v) && !/sk-|ghp_|github_pat_|bearer|xoxb-|akia/i.test(v);
const bool = (v: unknown): v is boolean => typeof v === 'boolean';
const uint = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;
const positiveUint = (v: unknown): v is number => uint(v) && v > 0;
const nullable = <T>(g: Guard<T>) => (v: unknown): v is T | null => v === null || g(v);
const list = <T>(g: Guard<T>) => (v: unknown): v is T[] => Array.isArray(v) && v.every(g);
const oneOf = <const T extends readonly string[]>(values: T) =>
  (v: unknown): v is T[number] => str(v) && values.includes(v);
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);
const watermarks = (v: unknown): v is Record<string, number> => record(v) && Object.values(v).every(uint);
type Fields = Record<string, Guard<unknown>>;
function shape<A extends Fields, B extends Fields = {}>(required: A, optional?: B) {
  return (v: unknown): v is { [K in keyof A]: Infer<A[K]> } & { [K in keyof B]?: Infer<B[K]> } =>
    record(v) && Object.entries(required).every(([k,g]) => Object.hasOwn(v,k) && g(v[k])) &&
    Object.keys(v).every(k => Object.hasOwn(required,k) || (!!optional && Object.hasOwn(optional,k) && optional[k]!(v[k])));
}

export const DELIVERY_CONTRACTS = ["research_report", "conditional_fix", "code_patch"] as const;
export const isDeliveryContract = oneOf(DELIVERY_CONTRACTS);
export type DeliveryContract = Infer<typeof isDeliveryContract>;
export const FAILURE_STAGES = ["profile", "frozen", "admission", "selection", "config", "oauth", "helper_lookup", "helper_spawn", "helper_get", "model_load", "codex_turn", "acp_turn", "claude_turn", "lease_recovery", "verification", "timeline"] as const;
export const isFailureStage = oneOf(FAILURE_STAGES);
export type FailureStage = Infer<typeof isFailureStage>;
export const CAUSE_CODES = ["PROFILE_MISSING", "BINDING_INVALID", "ADMISSION_DENIED", "OAUTH_FAILED", "MODEL_LOAD_FAILED", "VERIFIER_UNAVAILABLE", "TIMELINE_FAILED", "HELPER_INVALID_REPLY", "HELPER_EXIT_FAILED", "CONFIG_READ_FAILED", "MODEL_MISMATCH", "HELPER_NOT_FOUND", "HELPER_DENIED", "HELPER_TIMEOUT", "CREDENTIAL_MISSING", "PREPARATION_TIMEOUT", "STREAM_DISCONNECTED", "PROCESS_EXITED", "PROTOCOL_TIMEOUT", "FRAME_LIMIT", "INVALID_FRAME", "ENGINE_ERROR", "RUNTIME_CONTROL_HTTP_UNAVAILABLE", "RUNTIME_CONTROL_DISCOVERY_TIMEOUT", "RUNTIME_CONTROL_UNAVAILABLE", "APPROVAL_UNRECONCILED", "STOP_UNCONFIRMED", "LEASE_EXPIRED", "EXECUTION_INTERRUPTED",  "UNKNOWN"] as const;
export const isCauseCode = oneOf(CAUSE_CODES);
export type CauseCode = Infer<typeof isCauseCode>;
export const HELPER_LOOKUP_SOURCES = ["bundle_sibling", "verified_override", "native_sibling", "none"] as const;
export const isHelperLookupSource = oneOf(HELPER_LOOKUP_SOURCES);
export type HelperLookupSource = Infer<typeof isHelperLookupSource>;
export const HELPER_EXIT_KINDS = ["missing", "denied", "timeout", "signal", "nonzero", "invalid_reply", "empty", "cancelled", "ok"] as const;
export const isHelperExitKind = oneOf(HELPER_EXIT_KINDS);
export type HelperExitKind = Infer<typeof isHelperExitKind>;
export const PROJECTION_OUTCOMES = ["completed", "failed", "cancelled", "interrupted", "unknown"] as const;
export const isProjectionOutcome = oneOf(PROJECTION_OUTCOMES);
export type ProjectionOutcome = Infer<typeof isProjectionOutcome>;
export const PROJECTION_STATUSES = ["pending", "blocked", "passed", "rejected", "infra_unavailable", "skipped", "unknown"] as const;
export const isProjectionStatus = oneOf(PROJECTION_STATUSES);
export type ProjectionStatus = Infer<typeof isProjectionStatus>;
export const PROJECTION_VALIDITIES = ["valid", "incomplete", "error_stub_rejected", "missing"] as const;
export const isProjectionValidity = oneOf(PROJECTION_VALIDITIES);
export type ProjectionValidity = Infer<typeof isProjectionValidity>;
export const GATE_STATES = ["pending", "blocked", "passed"] as const;
export const isGateState = oneOf(GATE_STATES);
export type GateState = Infer<typeof isGateState>;
export const REVIEW_STATES = ["passed", "rejected", "infra_unavailable", "skipped"] as const;
export const isReviewState = oneOf(REVIEW_STATES);
export type ReviewState = Infer<typeof isReviewState>;
export const FINALIZATION_STATES = ["pending", "running", "completed", "no_reply", "failed", "unknown", "superseded"] as const;
export const isProjectionFinalizationState = oneOf(FINALIZATION_STATES);
export type ProjectionFinalizationState = Infer<typeof isProjectionFinalizationState>;
export const TIMELINE_STATES = ["none", "pending", "acked", "dead_letter", "unknown"] as const;
export const isTimelineState = oneOf(TIMELINE_STATES);
export type TimelineState = Infer<typeof isTimelineState>;
export const ATTEMPT_STATES = ["queued", "preparing", "running", "answered", "failed", "cancelled", "effect_unknown"] as const;
export const isAttemptState = oneOf(ATTEMPT_STATES);
export type AttemptState = Infer<typeof isAttemptState>;
export const MATTER_PRESENTATION_PHASES = ["queued", "running", "needs_user", "settling", "done", "failed", "cancelled", "effect_unknown"] as const;
export const isMatterPresentationPhase = oneOf(MATTER_PRESENTATION_PHASES);
export type MatterPresentationPhase = Infer<typeof isMatterPresentationPhase>;
export const MATTER_PRESENTATION_TONES = ["neutral", "active", "good", "warn", "danger"] as const;
export const isMatterPresentationTone = oneOf(MATTER_PRESENTATION_TONES);
export type MatterPresentationTone = Infer<typeof isMatterPresentationTone>;
export const ATTENTION_FLAGS = ["zero_tool_execution", "partial_execution_with_denials", "uncommitted_worktree_changes", "report_truncated"] as const;
export const isAttentionFlag = oneOf(ATTENTION_FLAGS);
export type AttentionFlag = Infer<typeof isAttentionFlag>;
export const PRESENTATION_ACTION_KINDS = [
  "merge_worktree",
  "inspect_dirty_worktree",
  "ask_worker_commit",
  "discard_worktree",
  "retry_finalization",
  "reconcile_unknown",
  "answer_gate",
  "rerun_matter",
  "close_matter",
  "open_detail",
  "open_permissions",
] as const;
export const isPresentationActionKind = oneOf(PRESENTATION_ACTION_KINDS);
export type PresentationActionKind = Infer<typeof isPresentationActionKind>;
const isVersionOne = (v: unknown): v is 1 => v === 1;
const attempt = shape({kind: oneOf(['attempt']), attemptId: ref});
const mail = shape({kind: oneOf(['result_mail']), resultId: ref, mailSeq: uint});
export type FailureSubjectV1 = Infer<typeof attempt> | Infer<typeof mail>;
export const isFailureSubjectV1 = (v: unknown): v is FailureSubjectV1 => attempt(v) || mail(v);
const gate = shape({gateId: str}), result = shape({resultId: str}), turn = shape({attemptId: str}), matter = shape({matterId: str});
export type ActionSubject = Infer<typeof gate> | Infer<typeof result> | Infer<typeof turn> | Infer<typeof matter>;
export const isActionSubject = (v: unknown): v is ActionSubject => gate(v) || result(v) || turn(v) || matter(v);

// Use this at raw subject boundaries. An object guard cannot recover two
// equivalent property names once JSON.parse has discarded the first one.
export function parseActionSubject(raw: string): ActionSubject | undefined {
  // Exactly two JSON strings (key and value) with no intervening members.
  // JSON.parse below checks escape syntax and decodes the property name.
  if (!/^\s*\{\s*"(?:[^"\\]|\\.)*"\s*:\s*"(?:[^"\\]|\\.)*"\s*\}\s*$/.test(raw)) return;
  try {
    const parsed: unknown = JSON.parse(raw);
    return isActionSubject(parsed) ? parsed : undefined;
  } catch (error) {
    if (!(error instanceof SyntaxError)) throw error;
    return;
  }
}

const isFailureFields = shape({
  subject: isFailureSubjectV1,
  failureStage: isFailureStage,
  causeCode: isCauseCode,
  helperLookupSource: isHelperLookupSource,
  helperExists: nullable(bool),
  helperExitKind: nullable(isHelperExitKind),
  retryable: bool,
  diagnosticId: ref,
  userSafeMessage: str,
}, {
  providerRef: ref,
  lastObservationAgeMs: uint,
  stopConfirmed: bool,
  durationMs: positiveUint,
});
type FailureFields = Infer<typeof isFailureFields>;
const messages: Record<CauseCode, [string,string]> = {
  PROFILE_MISSING: ["缺少助手配置", "Profile missing."],
  BINDING_INVALID: ["绑定无效", "Binding invalid."],
  ADMISSION_DENIED: ["运行权限不足", "Admission denied."],
  OAUTH_FAILED: ["授权失败", "Oauth failed."],
  MODEL_LOAD_FAILED: ["模型加载失败", "Model load failed."],
  VERIFIER_UNAVAILABLE: ["核验服务暂不可用", "Verifier unavailable."],
  TIMELINE_FAILED: ["消息入轴失败", "Timeline failed."],
  HELPER_INVALID_REPLY: ["凭据助手响应无效", "Helper invalid reply."],
  HELPER_EXIT_FAILED: ["凭据助手执行失败", "Helper exit failed."],
  CONFIG_READ_FAILED: ["未能读取模型配置", "Config read failed."],
  MODEL_MISMATCH: ["模型与绑定不匹配", "Model mismatch."],
  HELPER_NOT_FOUND: ["找不到凭据助手", "Helper not found."],
  HELPER_DENIED: ["凭据助手拒绝访问", "Helper denied."],
  HELPER_TIMEOUT: ["凭据助手超时", "Helper timeout."],
  CREDENTIAL_MISSING: ["缺少凭据", "Credential missing."],
  PREPARATION_TIMEOUT: ["准备超时", "Preparation timeout."],
  STREAM_DISCONNECTED: ["连接意外断开", "Connection lost"],
  PROCESS_EXITED: ["执行进程意外退出", "Process exited unexpectedly"],
  PROTOCOL_TIMEOUT: ["等待响应超时", "Response timed out"],
  FRAME_LIMIT: ["响应过大", "Response too large"],
  INVALID_FRAME: ["响应格式异常", "Invalid response"],
  RUNTIME_CONTROL_HTTP_UNAVAILABLE: ["引擎不支持本轮工具连接，消息尚未发送。请检查引擎设置。", "The engine does not support this tool connection. Check its settings. Your message was not sent."],
  RUNTIME_CONTROL_DISCOVERY_TIMEOUT: ["等待引擎确认工具超时，消息尚未发送。请检查引擎连接。", "The engine did not confirm its tools in time. Check the connection. Your message was not sent."],
  RUNTIME_CONTROL_UNAVAILABLE: ["本轮授权工具不可用，消息尚未发送。请检查权限和引擎设置。", "No authorized tools are available for this turn. Check permissions and engine settings. Your message was not sent."],
  ENGINE_ERROR: ["引擎报告错误", "Engine reported an error"],
  APPROVAL_UNRECONCILED: ["操作结果未确认", "Operation result unconfirmed"],
  STOP_UNCONFIRMED: ["未能确认停止", "Stop unconfirmed"],
  LEASE_EXPIRED: ["后台执行租约已过期，未能确认最终结果", "Execution lease expired, outcome unconfirmed"],
  EXECUTION_INTERRUPTED: ["执行中断", "Execution interrupted"],
  UNKNOWN: ["操作未完成", "Unknown."],
};
export type FailureV1 = Readonly<FailureFields>;
export const isFailureV1 = (v: unknown): v is FailureV1 =>
  isFailureFields(v) && messages[v.causeCode].includes(v.userSafeMessage);
export function createFailureV1(fields: Omit<FailureFields,'userSafeMessage'>, locale: 'zh'|'en'): FailureV1 {
  if (!isCauseCode(fields.causeCode)) throw new Error('Invalid cause');
  const value = {...fields, userSafeMessage: messages[fields.causeCode][locale === 'zh' ? 0 : 1]};
  if (!isFailureV1(value)) throw new Error('Invalid diagnostic');
  return Object.freeze({...value, subject: Object.freeze({...value.subject})});
}
export const isLocalizedText = shape({
  zh: str,
  en: str,
});
export type LocalizedText = Infer<typeof isLocalizedText>;
export const isProjectionDisplay = isLocalizedText;
export type ProjectionDisplay = LocalizedText;
export const isAvailableAction = shape({
  actionId: str,
  kind: isPresentationActionKind,
  label: isLocalizedText,
  enabled: bool,
  priority: uint,
}, {
  blockedReason: isLocalizedText,
});
export type AvailableAction = Infer<typeof isAvailableAction>;
export const isMatterPresentationV1 = shape({
  phase: isMatterPresentationPhase,
  tone: isMatterPresentationTone,
  badgeLabel: isLocalizedText,
  attentionFlags: list(isAttentionFlag),
  actions: list(isAvailableAction),
}, {
  detailLine: isLocalizedText,
  durationMs: positiveUint,
});
export type MatterPresentationV1 = Infer<typeof isMatterPresentationV1>;
export const isEvidenceCommandSample = shape({
  tool: str,
  summary: str,
  exitCode: nullable((v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v)),
  outcome: oneOf(["ok", "failed", "denied", "unknown"] as const),
});
export type EvidenceCommandSample = Infer<typeof isEvidenceCommandSample>;
export const isOverflowArtifactRef = shape({
  path: str,
  sha256: str,
  totalBytes: uint,
});
export type OverflowArtifactRef = Infer<typeof isOverflowArtifactRef>;
export const isExecutionEvidenceFact = shape({
  evidenceCaptured: bool,
  toolCallCount: uint,
  failedToolCount: uint,
  deniedToolCount: uint,
  touchedPathCount: uint,
  commandSamples: list(isEvidenceCommandSample),
}, {
  overflowArtifactRef: isOverflowArtifactRef,
});
export type ExecutionEvidenceFact = Infer<typeof isExecutionEvidenceFact>;
export const isWorktreeDiffStat = shape({
  files: uint,
  insertions: uint,
  deletions: uint,
});
export type WorktreeDiffStat = Infer<typeof isWorktreeDiffStat>;
export const isWorktreeFacts = shape({
  baseCommit: str,
  headCommit: str,
  aheadCommits: uint,
  dirtyCount: uint,
  untrackedCount: uint,
  unfinishedGitOp: nullable(str),
  changedFiles: list(str),
  diffStat: isWorktreeDiffStat,
});
export type WorktreeFacts = Infer<typeof isWorktreeFacts>;
export const isProjectionVerification = shape({
  status: isProjectionStatus,
  deliveryValidity: isProjectionValidity,
  l1: isGateState,
  l2: nullable(isReviewState),
  reasonCodes: list(str),
});
export type ProjectionVerification = Infer<typeof isProjectionVerification>;
export const isProjectionFinalization = shape({
  status: isProjectionFinalizationState,
}, {
  replyRef: str,
  summary: str,
  failure: isFailureV1,
});
export type ProjectionFinalization = Infer<typeof isProjectionFinalization>;
export const isProjectionTimeline = shape({
  status: isTimelineState,
}, {
  messageId: str,
  readAt: uint,
});
export type ProjectionTimeline = Infer<typeof isProjectionTimeline>;
export const isMatterProjectionV2 = shape({
  matterId: str,
  number: uint,
  briefRevision: uint,
  version: uint,
  executionOutcome: nullable(isProjectionOutcome),
  verification: isProjectionVerification,
  finalization: isProjectionFinalization,
  timeline: isProjectionTimeline,
  resourceAvailability: str,
  actionIds: list(str),
  semanticCode: str,
  display: isProjectionDisplay,
  presentation: isMatterPresentationV1,
}, {
  runId: str,
  epoch: uint,
  resultId: str,
});
export type MatterProjectionV2 = Infer<typeof isMatterProjectionV2>;
export const isTurnAttemptProjection = shape({
  inputId: str,
  attemptId: str,
  state: isAttemptState,
  version: uint,
  retryable: bool,
  actionIds: list(str),
}, {
  createdAtMs: uint,
  parentAttemptId: str,
  supersededByAttemptId: str,
  replacementState: str,
  failure: isFailureV1,
  durationMs: positiveUint,
  messageId: str,
});
export type TurnAttemptProjection = Infer<typeof isTurnAttemptProjection>;
export const isQuietRailProjection = shape({
  eventId: str,
  source: str,
  sortKey: uint,
  semanticCode: str,
  display: isProjectionDisplay,
  actorLabel: str,
  deepLink: str,
  pinned: bool,
}, {
  resultId: str,
  attemptId: str,
  foldedIntoMessageId: str,
});
export type QuietRailProjection = Infer<typeof isQuietRailProjection>;
export const isNeedsYouActionProjection = shape({
  actionId: str,
  subject: isActionSubject,
  version: uint,
  kind: str,
  display: isProjectionDisplay,
  target: str,
  enabled: bool,
  priority: uint,
}, {
  blockedReason: str,
});
export type NeedsYouActionProjection = Infer<typeof isNeedsYouActionProjection>;
export const isReadProjectionV1Request = shape({
  workspaceId: str,
  botId: str,
  logicalConversationId: str,
  limit: uint,
  locale: str,
}, {
  afterSeq: uint,
  cursor: str,
});
export type ReadProjectionV1Request = Infer<typeof isReadProjectionV1Request>;
export const isReadProjectionV1Response = shape({
  schemaVersion: isVersionOne,
  generation: uint,
  snapshotSeq: uint,
  logicalConversationId: str,
  segmentNo: uint,
  sourceWatermarks: watermarks,
  items: list(isMatterProjectionV2),
  attempts: list(isTurnAttemptProjection),
  rail: list(isQuietRailProjection),
  actions: list(isNeedsYouActionProjection),
  tombstones: list(str),
  resetRequired: bool,
}, {
  nextCursor: str,
  archivedTotal: uint,
  hasMoreArchived: bool,
  nextArchivedCursor: str,
});
export type ReadProjectionV1Response = Infer<typeof isReadProjectionV1Response>;

declare module './project.ts' {
  interface BotListItem {
    readonly botId?: string;
    readonly logicalConversationId?: string;
  }
}
export type ProjectionScope = Pick<ReadProjectionV1Request, 'workspaceId' | 'botId' | 'logicalConversationId'>;
export type ProjectionActionCommand = ProjectionScope & {
  actionId: string; operationId: string; expectedVersion: number; answers?: unknown;
};
export type ProjectionActionResponse =
  | {status: 'committed'; receipt: unknown}
  | {status: 'pending_reconciliation'; reason: string};
export type ResolveLegacyDeepLinkRequest = ProjectionScope & {
  sourceConversationId: string; messageId: string; originalOrdinal?: number;
};
export type ResolveLegacyDeepLinkResponse = {
  logicalConversationId: string; seq: number; messageId: string; segmentNo: number; sourceProvenance: unknown;
};
export type ReadArchivedMatterRequest = ProjectionScope & {
  matterId: string; messageId?: string; cursor?: string; limit?: number;
};
export type ReadArchivedMatterResponse = {messages: Record<string, unknown>[]; nextCursor?: string | null};
export type OfflineCutoverRequired = {ok: false; code: 'offline_cutover_required'; userVersion: number};
export type ProjectionRpcResult<T> = T | OfflineCutoverRequired | {
  ok: false; code: 'HistoricalSourceUnavailable' | 'QuarantinedUnknown' | 'PermissionDenied' | 'VERSION_CONFLICT'
    | 'INVALID_INPUT' | 'BINDING_INVALID' | 'UPGRADE_REQUIRED' | 'UNAVAILABLE' | 'PROJECT_AGENT_DISABLED';
};
