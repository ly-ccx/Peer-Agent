/**
 * Bot list projection. Sort is recent activity only.
 * needsYou changes the badge and the filter, not the order.
 */

import type { BotInputDeliveryBlocker } from './bot-conversation-read.ts';
import type { MatterRunFailure, MatterRunFailureReceipt } from './project-matter.ts';
import type { ProjectModelPolicy } from './model-routing.ts';
import type { PendingApprovalState, WorkSessionStatus } from './delegation.ts';
import type { FollowUpProjection } from './task-overview.ts';

export interface DiagnosticText { readonly length: number; readonly sha256: string }
export interface ProjectAgentDiagnosticTiming {
  readonly startedAt: string; readonly finishedAt: string; readonly durationMs: number;
  readonly outcome: 'done' | 'error' | 'preempted';
}
export interface ProjectDiagnostics {
  readonly schemaVersion: 1; readonly generatedAt: string | null; readonly errors: readonly string[];
  readonly scheduler: {
    readonly stats: { readonly active: number | null; readonly waiting: number | null; readonly limit: number | null };
    readonly queue: readonly { readonly workspace: DiagnosticText | null; readonly plan: DiagnosticText | null; readonly priority: string; readonly enqueuedAt: string | null }[];
    readonly projects: readonly { readonly workspace: DiagnosticText | null; readonly slots: { readonly read: number | null; readonly write: number | null; readonly isolated: number | null };
      readonly queue: readonly { readonly session: DiagnosticText | null; readonly priority: string; readonly enqueuedAt: string | null; readonly reason: string | null }[] }[];
  } | null;
  readonly bots: readonly {
    readonly identity: DiagnosticText | null; readonly workspace: '.'; readonly errors: readonly string[];
    readonly lease: { readonly holder: DiagnosticText | null; readonly surface: string; readonly pid: number | null; readonly acquiredAt: string | null; readonly heartbeatAt: string | null } | null;
    readonly inputDeliveryBlocker?: BotInputDeliveryBlocker | null;
    readonly input: { readonly depth: number | null; readonly executionDepth: number | null; readonly cursor: DiagnosticText | null; readonly executedCursor: DiagnosticText | null } | null;
    readonly inbox: { readonly cursor: number | null; readonly events: readonly { readonly identity: DiagnosticText | null; readonly seq: number | null; readonly at: string | null; readonly kind: string }[] } | null;
    readonly approvals: readonly { readonly identity: DiagnosticText | null; readonly state: 'open' | 'stale'; readonly capability: DiagnosticText | null; readonly summary: DiagnosticText | null; readonly at: string | null }[];
    readonly objectives: readonly { readonly identity: DiagnosticText | null; readonly status: string; readonly autonomy: string;
      readonly watches: readonly { readonly identity: DiagnosticText | null; readonly kind: string; readonly source: string; readonly paths: readonly string[];
        readonly lastObservationAt: string | null; readonly nextRunAt: string | null; readonly pending: boolean; readonly unavailable: boolean }[] }[];
    readonly turns: readonly { readonly identity: DiagnosticText | null; readonly startedAt: string | null; readonly finishedAt: string | null; readonly durationMs: number | null; readonly outcome: string }[];
  }[];
}
export type ProjectDiagnosticsRequest = { readonly action: 'read' | 'export' };
export type ProjectDiagnosticsResult =
  | { readonly ok: true; readonly report: ProjectDiagnostics; readonly saved?: boolean; readonly cancelled?: boolean }
  | { readonly ok: false; readonly code: 'INVALID_INPUT' | 'DIAGNOSTICS_UNAVAILABLE' | 'DIAGNOSTICS_SAVE_FAILED' };

export interface ProjectRegistryEntry {
  readonly workspaceId: string;
  readonly path: string;
  readonly realPath: string;
  readonly createdAt: string;
  readonly previousPaths: readonly string[];
  readonly remoteAlias?: string;
}

export interface ProjectHostTakeoverRequest {
  readonly workspaceId: string;
}

export type ProjectHostTakeoverResult =
  | { readonly ok: true; readonly requested: boolean; readonly alreadyHost?: boolean }
  | { readonly ok: false; readonly code: 'PROJECT_AGENT_DISABLED' | 'NOT_FOUND' | 'HOST_UNAVAILABLE' | 'INVALID_INPUT' };

export const BOT_AVATAR_HEADS = [
  'none',
  'beret',
  'glasses',
  'beanie',
  'vermeer',
  'straw',
  'headphones',
  'crown',
] as const;

export type BotAvatarHead = (typeof BOT_AVATAR_HEADS)[number];

export const BOT_AVATAR_NECKS = [
  'none',
  'bowtie',
  'scarf',
  'sweater',
  'moon',
  'sailor',
  'cape',
] as const;

export type BotAvatarNeck = (typeof BOT_AVATAR_NECKS)[number];

export interface BotAvatarPartsPatch {
  readonly shape?: string;
  readonly color?: string;
  readonly head?: BotAvatarHead;
  readonly neck?: BotAvatarNeck;
  readonly backdrop?: boolean;
}

export type BotAvatar =
  | {
      readonly kind: 'generated';
      readonly shape: string;
      readonly color: string;
      readonly variant?: number;
      readonly head?: BotAvatarHead;
      readonly neck?: BotAvatarNeck;
      readonly backdrop?: boolean;
    }
  | { readonly kind: 'image'; readonly ref: string };

export type BotAvatarReadResult =
  | { readonly ok: true; readonly dataUrl: string }
  | { readonly ok: false; readonly code: 'PROJECT_AGENT_DISABLED' | 'NOT_FOUND' | 'INVALID_IMAGE' };

export type BotCommunicationStyle = 'natural' | 'concise' | 'detailed' | 'technical';
export type BotProfileCommunicationStyle = 'inherit' | BotCommunicationStyle;

/** Per-bot capability mounting overrides (inherits global enabled state when absent). */
export interface BotCapabilityPolicy {
  /** Skill IDs explicitly mounted on this bot (overrides global disable). */
  readonly enabledSkillIds?: readonly string[];
  /** Skill IDs explicitly unmounted on this bot (overrides global/workspace enable). */
  readonly disabledSkillIds?: readonly string[];
  /** MCP server IDs explicitly mounted on this bot (overrides global disable). */
  readonly enabledMcpIds?: readonly string[];
  /** MCP server IDs explicitly unmounted on this bot (overrides global enable). */
  readonly disabledMcpIds?: readonly string[];
}

export type RuntimeKind = 'peer' | 'codex' | 'claude_code' | 'acp';

export interface RuntimeBinding {
  readonly fastMode?: boolean;
  readonly kind: RuntimeKind;
  readonly instanceId?: string;
  readonly model?: string;
  readonly effort?: string;
  readonly profileOverride?: string;
  readonly acpProductId?: string;
}

export interface RuntimeCapabilities {
  readonly supportsDirectChat: boolean;
  readonly supportsPersistentThread: boolean;
  readonly supportsMidTurnSteer: boolean;
  readonly supportsApprovalBridge: 'host' | 'callback' | 'sandbox' | 'read_only';
  readonly supportsMcpPassthrough: boolean;
  readonly supportsBrowserNative: boolean;
  readonly supportsResume: boolean;
  readonly supportsCancel: boolean;
  readonly supportsPreDispatchRoundLimit: boolean;
  readonly supportsProcessTreeContainment: boolean;
  readonly supportsImageInput?: boolean;
  readonly quotaSource: 'subscription' | 'api_ledger' | 'log' | 'combined';
  readonly models: readonly string[];
  readonly efforts: readonly string[];
}

/**
 * Three-state resolution of whether a runtime supports native image attachments.
 * Mirrors `peer_protocol::runtime_harness::resolve_image_input_support`:
 * - `true` / `false`: observed capability or safe kind default.
 * - `undefined`: unrefreshed legacy ACP cache without vision-marked models.
 */
export function resolveRuntimeImageInputSupport(
  kind: RuntimeKind,
  capabilities?: Pick<RuntimeCapabilities, 'supportsImageInput'> | null,
  routingModels?: readonly { readonly supportsVision?: boolean }[] | null,
): boolean | undefined {
  if (typeof capabilities?.supportsImageInput === 'boolean') {
    return capabilities.supportsImageInput;
  }
  if (kind === 'peer' || kind === 'codex' || kind === 'claude_code') {
    return true;
  }
  if (routingModels?.some((model) => model.supportsVision === true)) {
    return true;
  }
  return undefined;
}

export interface RuntimeProbeResult {
  /** Admission of the engine's default binding for a new direct turn. */
  readonly admitted: boolean;
  readonly admissionCode?: string;
  readonly kind: RuntimeKind;
  readonly instanceId: string;
  readonly version: string | null;
  readonly protocol: string | null;
  readonly capabilities: RuntimeCapabilities | null;
  readonly admissionBlockers: readonly { code: string; missingCapability: string; reason: string }[];
  readonly diagnostic: string | null;
}

export interface RuntimeFrozenIdentity {
  readonly runRuntimeKind: RuntimeKind;
  readonly modelProviderId?: string;
  readonly runtimeInstanceId: string;
  readonly manifestId?: string;
  readonly instanceConfigFingerprint?: string;
  readonly model: string | null;
  readonly effort: string | null;
  readonly profileRevision: string | null;
  readonly accountScope: string | null;
  readonly accountUsageRevision: string | null;
  readonly worktreeId: string | null;
  readonly runId: string;
  readonly turnId: string;
  readonly attemptId: string;
}

export interface WorkerRuntimeSpec {
  readonly instanceId: string;
  readonly model?: string | null;
  readonly effort?: string | null;
}

export interface DelegatedTaskContract {
  readonly sessionId: string;
  readonly planId?: string | null;
  readonly title: string;
  readonly goal: string;
  readonly successCriteria: readonly { id: string; kind: string; description: string }[];
  readonly readOnly: boolean;
  readonly followUpEpoch: number;
  readonly followUpPrompt?: string | null;
  readonly turnBudget?: number | null;
  readonly runtimeSpec?: WorkerRuntimeSpec;
}

export interface ContextHandoffPack {
  readonly packVersion: number;
  readonly sourceRuntimeInstanceId: string;
  readonly sourceRuntimeKind: RuntimeKind | null;
  readonly sourceAttemptId: string | null;
  readonly matterId: string | null;
  readonly currentGoal: string;
  readonly decisions: readonly string[];
  readonly touchedFiles: readonly string[];
  readonly fileRevisions?: Readonly<Record<string, string>>;
  readonly recentTurnsSummary: string;
  readonly openQuestions: readonly string[];
  readonly sourceLinks: readonly string[];
}

export interface ConversationHandoffOrigin {
  readonly sourceConversationId: string;
  readonly sourceTitle: string;
  readonly sourceInstanceId: string;
  readonly sourceKind: RuntimeKind | null;
  readonly packBytes: number;
  readonly createdAt: string;
}

export interface LockedConversationRuntime {
  readonly kind: RuntimeKind;
  readonly instanceId: string;
  readonly manifestId: string;
  readonly accountScopeFingerprint: string;
  readonly lockedAt: string;
  readonly handoffOrigin?: ConversationHandoffOrigin;
}

export interface DirectConversationRuntime {
  readonly conversationId?: string;
  readonly runtimeState: 'empty' | 'locked' | 'unavailable' | 'legacy_mixed_readonly';
  readonly lockedRuntime?: LockedConversationRuntime;
  readonly runtimeCandidate?: RuntimeBinding | null;
  readonly runtimeDiagnostic?: string;
  readonly handoffDestinationId?: string | null;
}

export interface ConversationHandoffPreviewRequest {
  readonly workspaceId: string;
  readonly sourceConversationId: string;
  readonly targetInstanceId: string;
  readonly targetModel?: string;
  readonly targetEffort?: string;
}

export interface ConversationHandoffCommitRequest extends ConversationHandoffPreviewRequest {
  readonly operationId: string;
  readonly sourceRevision: string;
  readonly targetRevision?: number;
  /** Drop unread queued inputs when they are the only reason the source cannot settle. */
  readonly discardQueuedInputs?: boolean;
}

export type ConversationHandoffPreviewResult =
  | { readonly ok: true; readonly version: 1; readonly sourceRevision: string;
    readonly settled: boolean; readonly blockers: readonly string[];
    readonly pack: ContextHandoffPack | null; readonly byteLength: number | null; readonly truncated: boolean;
    readonly targetAdmission: { readonly admitted: boolean; readonly revision?: number; readonly code?: string; readonly diagnostic?: string } }
  | { readonly ok: false; readonly code: string; readonly message?: string };

export type ConversationHandoffCommitResult =
  | { readonly ok: true; readonly version: 1; readonly conversationId: string; readonly lockedRuntime: LockedConversationRuntime }
  | { readonly ok: false; readonly code: string; readonly message?: string };

export type CreateDirectConversationResult =
  | { readonly ok: true; readonly created: true; readonly conversationId: string }
  | { readonly ok: false; readonly code: string; readonly message?: string };

export interface BotProfile {
  readonly runtimeBinding?: RuntimeBinding;
  readonly kind?: 'project' | 'global';
  readonly workspaceId: string;
  readonly displayName: string;
  readonly avatar: BotAvatar;
  readonly managed?: boolean;
  /** Immutable root for direct-conversation ownership and Matter parentage. */
  readonly agentConversationId?: string;
  /** Current direct thread. Absent means the root is still the active thread. */
  readonly activeConversationId?: string;
  readonly proactivity?: 'inherit' | 'quiet' | 'low' | 'standard' | 'high' | 'muted';
  readonly communicationStyle?: BotProfileCommunicationStyle;
  /** Absent means this bot uses memory. */
  readonly memoryEnabled?: boolean;
  readonly planApproval?: 'never' | 'writes' | 'always';
  readonly acceptancePolicy?: 'auto' | 'confirm';
  /** Policy acceptance keeps a separate merge confirmation unless explicitly enabled. */
  readonly autoHandoffOnPolicyAccept?: boolean;
  /** ADR 127: user-delegated unknown-outcome closure policy. Absent or null means ask; the model can never write it. */
  readonly unknownOutcomePolicy?: { readonly tier: 'ask' | 'bot_verified'; readonly policyId: string; readonly revision: number; readonly delegatedAt?: string; readonly updatedAt: string } | null;
  /** Archived deletion intent, retained until each cleanup step is persisted. */
  readonly deletionCleanup?: { readonly folder: string; readonly trashPending: boolean; readonly removePending: boolean } | null;
  readonly modelPolicy?: ProjectModelPolicy | null;
  /** Bot-mounted Skills & MCP overrides inherited by all derived child tasks. */
  readonly capabilityPolicy?: BotCapabilityPolicy | null;
  readonly updatedAt?: string;
}

export function isGlobalBotProfile(profile: Pick<BotProfile, 'kind'> | null | undefined): boolean {
  return profile?.kind === 'global';
}

export interface GlobalBotPreferences {
  readonly visible: boolean;
  readonly pinned: boolean;
  readonly revision: string;
}

export type GlobalBotPreferencesUpdate = { readonly expectedRevision: string } & (
  | { readonly visible: boolean; readonly pinned?: boolean }
  | { readonly visible?: boolean; readonly pinned: boolean }
);

export type GlobalBotErrorCode =
  | 'BUILTIN_GLOBAL_BOT_PROTECTED'
  | 'GLOBAL_BOT_IDENTITY_CONFLICT'
  | 'GLOBAL_BOT_BOOTSTRAP_INCOMPLETE'
  | 'PROTECTED_PATH'
  | 'CORRUPT_REGISTRY'
  | 'CORRUPT_PROFILE'
  | 'RUNTIME_UNAVAILABLE'
  | 'POLICY_UNAVAILABLE'
  | 'POLICY_RESOURCE_LIMIT'
  | 'STORE_LOCK_BUSY'
  | 'STORE_LOCK_OWNERSHIP_CHANGED'
  | 'STORE_COMMIT_UNCERTAIN'
  | 'BACKGROUND_READ_FAILED'
  | 'BACKGROUND_VERSION_CHANGED'
  | 'BACKGROUND_HISTORY_CORRUPT'
  | 'BACKGROUND_HISTORY_LIMIT'
  | 'INVALID_INPUT'
  | 'INVALID_PATH'
  | 'INVALID_WORKSPACE'
  | 'INVALID_SETTINGS'
  | 'SETTINGS_CONFLICT'
  | 'IO_ERROR'
  | 'SERIALIZE_ERROR'
  | 'ARCHIVED'
  | 'OUT_OF_SCOPE'
  | 'NOT_FOUND'
  | 'AVATAR_EXHAUSTED'
  | 'CANCELLED';

export type GlobalBotRpcFailure = { readonly ok: false; readonly code: GlobalBotErrorCode };

export type GlobalBotPreferencesResult =
  | ({ readonly ok: true } & GlobalBotPreferences)
  | GlobalBotRpcFailure;

export type EnsureGlobalBotResult =
  | { readonly ok: true; readonly workspaceId: string; readonly profile: BotProfile; readonly created: boolean }
  | GlobalBotRpcFailure;

export const BOT_CONTEXT_BOUNDARY_KIND = 'context_boundary';

export type NewBotConversationResult =
  | { readonly ok: true; readonly created: boolean; readonly boundaryId: string | null; readonly revision: number; readonly timestamp: string | null }
  | { readonly ok: false; readonly code: string };

export interface GlobalBotRpc {
  readonly 'project.bot.newConversation': { readonly params: { readonly workspaceId: string }; readonly result: NewBotConversationResult };
  readonly 'project.bot.ensureGlobal': { readonly params: Record<string, never>; readonly result: EnsureGlobalBotResult };
  readonly 'project.bot.globalPreferences.get': { readonly params: Record<string, never>; readonly result: GlobalBotPreferencesResult };
  readonly 'project.bot.globalPreferences.update': { readonly params: GlobalBotPreferencesUpdate; readonly result: GlobalBotPreferencesResult };
}

export interface GlobalBotRpcNotifications {
  readonly 'project.bot.globalPreferences.changed': GlobalBotPreferences;
}

export interface BotRowState {
  readonly needsYou: number;
  readonly attentionExpiresAt?: string;
  readonly unread: number;
  readonly running: number;
  /** Ephemeral status of the runner hosted by this desktop process. */
  readonly agentStatus?: 'idle' | 'thinking' | 'waiting_provider' | 'error';
}

export const BOT_TIMEOUT_METHODS = ['initialize', 'session/load', 'session/resume', 'session/new', 'session/set_model',
  'session/set_config_option', 'session/close', 'session/prompt'] as const;

export interface BotProtocolTimeout {
  readonly method: typeof BOT_TIMEOUT_METHODS[number];
  readonly phase: 'write' | 'response';
  readonly elapsedMs: number;
  readonly budgetMs: number;
}

export type BotPreviewCard =
  | { readonly kind: 'agent_unavailable'; readonly errorCode: string; readonly timeout?: BotProtocolTimeout; readonly restoreTimeout?: BotProtocolTimeout }
  | ({ readonly kind: 'matter_run_failure' } & Pick<MatterRunFailureReceipt, 'number' | 'title' | 'transition'> & Pick<MatterRunFailure, 'failureStage'>)
  | { readonly kind: 'matter_delivery' };

export interface BotListItem {
  readonly workspaceId: string;
  readonly profile: BotProfile;
  readonly preview: string;
  readonly lastPreviewCard?: BotPreviewCard;
  readonly lastActiveAt: string;
  readonly state: BotRowState;
  readonly activeSessions?: readonly BotListSession[];
  readonly activeSessionTotal?: number;
  readonly historySessionTotal?: number;
  /** Engine of the live direct thread. Absent until that thread chooses one. */
  readonly activeRuntimeBinding?: RuntimeBinding;
}

export interface BotListFilter {
  readonly query?: string;
  readonly needsYouOnly?: boolean;
}

/** Bounded, redacted display preview; never an execution or Evidence object. */
export interface ProjectAgentToolPreview {
  readonly text: string;
  readonly truncated: boolean;
  readonly redacted: boolean;
}

export interface ReplyTraceTool {
  readonly verb: string;
  readonly status?: 'done' | 'failed' | 'cancelled' | 'unknown';
  readonly commandPreview?: string;
  readonly targetSummary?: string;
  readonly errorCode?: string;
  readonly errorSummary?: string;
  readonly matchCount?: number;
}

export interface ReplyTraceModelSpan {
  readonly id?: number;
  readonly timingSource?: 'measured' | 'engine_events';
  readonly startedAtMs: number;
  /** Omitted for the single provisional model span in live Activity. */
  readonly endedAtMs?: number;
  readonly inProgress?: boolean;
  readonly durationMs: number;
  readonly failed?: boolean;
  /** Public assistant commentary following host admission and redaction. */
  readonly text?: string;
}

export interface ReplyTraceSummary {
  readonly steps: number;
  readonly failures: number;
  readonly totalDurationMs?: number;
  readonly modelDurationMs?: number;
  readonly toolDurationMs?: number;
}

export interface WorkReplyTrace {
  readonly startedAt: string;
  readonly summary: ReplyTraceSummary;
  readonly previousTurnId?: string;
}

export interface ProjectAgentToolActivity {
  readonly kind: 'tool';
  readonly id: string;
  readonly name: string;
  readonly status: 'preparing' | 'running' | 'awaiting_permission' | 'done' | 'error' | 'stopped';
  readonly startedAt?: string;
  readonly finishedAt?: string;
  readonly startedAtMs?: number;
  readonly endedAtMs?: number;
  readonly durationMs?: number;
  readonly trace?: ReplyTraceTool;
  readonly summary?: string;
  readonly input?: ProjectAgentToolPreview;
  readonly result?: ProjectAgentToolPreview;
  readonly receivedChars?: number;
  readonly permissionDeadlineAt?: string;
}

/** Public conversation update, never hidden reasoning, Tool Result or Evidence.
 * User agent_turn records may persist these as publicUpdates (100 / 32000 chars).
 * Legacy rounds[].text is not a public-update source.
 * role is the host-assigned display identity (ADR87 D4): opening = the first public
 * text before any tool activity in the visible reply; every other public text is
 * narration. Absent role means a pre-2026-11-09 legacy record; do not guess one.
 */
export interface ProjectAgentPublicUpdate {
  readonly id: string;
  readonly text: string;
  readonly role?: 'opening' | 'narration';
}

/** Display contract version for persisted agent_turn records (ADR87 D4).
 * Version 2: public text carries role, the canonical agent_reply is the only
 * answer body, and the implicit pure-text fallback reply is closed. Absent
 * version means a legacy record and must keep legacy presentation.
 */
export const AGENT_TURN_DISPLAY_CONTRACT = 2 as const;

/** Ephemeral interactive-turn presentation, including explicit wake retries. No hidden reasoning or Evidence. */
export interface ProjectAgentActivity {
  readonly runtimeContextUsage?: { readonly used: number; readonly size?: number };
  readonly usage?: { readonly inputTokens: number; readonly outputTokens: number; readonly cacheReadTokens: number; readonly cacheWriteTokens: number; readonly totalTokens: number };
  /** Same-turn successful local file results only; navigation hints never grant access. */
  readonly resourceReferences?: readonly import('./document-reference.ts').BotResourceReferenceHint[];
  readonly workspaceId: string;
  readonly conversationId: string;
  readonly turnId: string;
  /** Existing coordination identity; several execution attempts may serve one reply. */
  readonly workId?: string;
  readonly revision: number;
  readonly startedAt: string;
  readonly priorWorkTrace?: WorkReplyTrace;
  readonly finishedAt?: string;
  readonly modelSelection?: Pick<import('./model-routing.ts').RuntimeModelSelection, 'modelProviderId' | 'reasoningEffort'>;
  readonly replyTo: readonly string[];
  readonly modelSpans?: readonly ReplyTraceModelSpan[];
  readonly phase: 'waiting' | 'thinking' | 'responding' | 'tool' | 'awaiting_permission' | 'settling' | 'done' | 'error' | 'stopped' | 'disposed';
  readonly replyText: string;
  /** A factual recovery event, cleared when the next provider event arrives. */
  readonly recovery?: 'connection' | 'provider';
  readonly segments: readonly (
    | ({ readonly kind: 'text' } & ProjectAgentPublicUpdate)
    | { readonly kind: 'reasoning_summary'; readonly id: string; readonly text: string }
    | ProjectAgentToolActivity
  )[];
}

export interface ProjectAgentStopResponseRequest {
  readonly workspaceId: string;
  readonly turnId: string;
}
export type ProjectAgentStopResponseResult =
  | { readonly ok: true }
  | { readonly ok: false; readonly code: 'PROJECT_AGENT_DISABLED' | 'NOT_FOUND' | 'HOST_OFFLINE' | 'STALE_TURN' | 'INVALID_INPUT' };

export interface BotListSession {
  readonly runtimeIdentity?: import('./project.ts').RuntimeFrozenIdentity;
  readonly matterId?: string;
  readonly matterNumber?: number;
  readonly followUpEpoch?: number;
  readonly runAvailable?: boolean;
  readonly startedAt?: string;
  readonly endedAt?: string;
  readonly presentation?: import('./projection.ts').MatterPresentationV1;
  readonly sessionId?: string;
  readonly title?: string;
  readonly status: WorkSessionStatus;
  readonly updatedAt?: string;
  readonly followUp?: FollowUpProjection;
  readonly phaseLabel?: string;
  readonly anchorMessageId?: string;
  readonly planId?: string;
  readonly conversationId?: string;
  readonly queueReason?: string;
  readonly resultConfirmationRequired?: boolean;
  readonly completionReviewRequired?: boolean;
}

export interface BotListApproval {
  readonly state: PendingApprovalState;
}

export interface BotListMessage {
  readonly role: 'user' | 'assistant';
  readonly text: string;
  readonly previewCard?: BotPreviewCard;
  readonly at: string;
  /** silent replies stay in the conversation and do not raise the unread badge. */
  readonly countUnread?: boolean;
}

export const BOT_AVATAR_SHAPES = [
  'circle',
  'square',
  'triangle',
  'diamond',
  'hex',
  'pill',
  'star',
  'arch',
] as const;

export const BOT_AVATAR_COLORS = [
  '#6474e5',
  '#f36d63',
  '#f4ad45',
  '#61b68c',
  '#a884e5',
  '#e774ad',
  '#55bac7',
  '#a8a59f',
] as const;

// Profiles saved before variant was persisted used this order when rotating coats.
const LEGACY_ROTATION_ORDER = [
  'circle', 'square', 'pill', 'arch', 'hex', 'diamond', 'triangle', 'star',
] as const satisfies readonly (typeof BOT_AVATAR_SHAPES)[number][];

export function resolveLegacyBotAvatarShape(shape: string, variant: number) {
  const index = LEGACY_ROTATION_ORDER.findIndex(item => item === shape);
  return LEGACY_ROTATION_ORDER[(Math.max(0, index) + variant) % LEGACY_ROTATION_ORDER.length] ?? 'circle';
}

const RUNNING_STATUSES = new Set<WorkSessionStatus>(['starting', 'running', 'verifying']);

function fnv1a(text: string): number {
  let hash = 0x811c9dc5;
  for (let index = 0; index < text.length; index += 1) {
    hash ^= text.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

export function generateAvatar(workspaceId: string): Extract<BotAvatar, { kind: 'generated' }> {
  const hash = fnv1a(workspaceId);
  const shape = BOT_AVATAR_SHAPES[hash % BOT_AVATAR_SHAPES.length] ?? BOT_AVATAR_SHAPES[0];
  const color = BOT_AVATAR_COLORS[(hash >>> 16) % BOT_AVATAR_COLORS.length] ?? BOT_AVATAR_COLORS[0];
  const variant = (hash >>> 8) % 32;
  return { kind: 'generated', shape, color, variant };
}

function latestIso(values: readonly (string | undefined)[]): string {
  let best = '';
  for (const value of values) {
    if (!value) continue;
    if (!best || value > best) best = value;
  }
  return best;
}

export function projectBotListItem(input: {
  readonly profile: BotProfile;
  readonly lastMessage?: BotListMessage | null;
  readonly sessions?: readonly BotListSession[];
  readonly approvals?: readonly BotListApproval[];
  readonly attention?: readonly { readonly id: string }[];
  readonly readCursor?: string | null;
}): BotListItem {
  const sessions = input.sessions ?? [];
  const attention = new Set((input.attention ?? []).map(item => item.id));
  const running = sessions.filter((item) => RUNNING_STATUSES.has(item.status)).length;
  const lastMessage = input.lastMessage ?? null;
  const unread = lastMessage
    && lastMessage.role === 'assistant'
    && lastMessage.countUnread !== false
    && (!input.readCursor || lastMessage.at > input.readCursor)
    ? 1
    : 0;
  return {
    workspaceId: input.profile.workspaceId,
    profile: input.profile,
    preview: lastMessage?.text ?? '',
    ...(lastMessage?.previewCard ? { lastPreviewCard: lastMessage.previewCard } : {}),
    lastActiveAt: latestIso([
      lastMessage?.at,
      input.profile.updatedAt,
      ...sessions.map((item) => item.updatedAt),
    ]),
    state: {
      needsYou: attention.size,
      unread,
      running,
    },
  };
}

function activityMs(item: BotListItem): number {
  const parsed = Date.parse(item.lastActiveAt);
  return Number.isFinite(parsed) ? parsed : 0;
}

export function sortBotList(items: readonly BotListItem[]): BotListItem[] {
  return items
    .map((item, index) => ({ item, index }))
    .sort((left, right) => {
      const byTime = activityMs(right.item) - activityMs(left.item);
      if (byTime !== 0) return byTime;
      return left.index - right.index;
    })
    .map((entry) => entry.item);
}

export function filterBotList(items: readonly BotListItem[], filter: BotListFilter = {}): BotListItem[] {
  const query = filter.query?.trim().toLowerCase() ?? '';
  return items.filter((item) => {
    if (filter.needsYouOnly === true && item.state.needsYou <= 0) return false;
    if (!query) return true;
    const haystack = `${item.profile.displayName}\n${item.preview}`.toLowerCase();
    return haystack.includes(query);
  });
}

function dedupCapabilityIds(ids: readonly string[] | undefined): string[] {
  if (!Array.isArray(ids)) return [];
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of ids) {
    if (typeof raw !== 'string') continue;
    const trimmed = raw.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

export function normalizeBotCapabilityPolicy(
  policy: BotCapabilityPolicy | null | undefined,
): BotCapabilityPolicy | null {
  if (!policy || typeof policy !== 'object') return null;
  const disabledSkillIds = dedupCapabilityIds(policy.disabledSkillIds);
  const disabledSkillSet = new Set(disabledSkillIds);
  const enabledSkillIds = dedupCapabilityIds(policy.enabledSkillIds).filter((id) => !disabledSkillSet.has(id));
  const disabledMcpIds = dedupCapabilityIds(policy.disabledMcpIds);
  const disabledMcpSet = new Set(disabledMcpIds);
  const enabledMcpIds = dedupCapabilityIds(policy.enabledMcpIds).filter((id) => !disabledMcpSet.has(id));
  if (
    enabledSkillIds.length === 0
    && disabledSkillIds.length === 0
    && enabledMcpIds.length === 0
    && disabledMcpIds.length === 0
  ) {
    return null;
  }
  return {
    ...(enabledSkillIds.length > 0 ? { enabledSkillIds } : {}),
    ...(disabledSkillIds.length > 0 ? { disabledSkillIds } : {}),
    ...(enabledMcpIds.length > 0 ? { enabledMcpIds } : {}),
    ...(disabledMcpIds.length > 0 ? { disabledMcpIds } : {}),
  };
}

export function hasBotCapabilityOverrides(policy: BotCapabilityPolicy | null | undefined): boolean {
  return normalizeBotCapabilityPolicy(policy) !== null;
}

export function resolveBotSkillEnabled(
  policy: BotCapabilityPolicy | null | undefined,
  skillId: string,
  defaultEnabled: boolean,
): boolean {
  if (!policy) return defaultEnabled;
  if (policy.disabledSkillIds?.includes(skillId)) return false;
  if (policy.enabledSkillIds?.includes(skillId)) return true;
  return defaultEnabled;
}

export function resolveBotMcpEnabled(
  policy: BotCapabilityPolicy | null | undefined,
  mcpId: string,
  defaultEnabled: boolean,
): boolean {
  if (!policy) return defaultEnabled;
  if (policy.disabledMcpIds?.includes(mcpId)) return false;
  if (policy.enabledMcpIds?.includes(mcpId)) return true;
  return defaultEnabled;
}

export function toggleBotSkillOverride(
  policy: BotCapabilityPolicy | null | undefined,
  skillId: string,
  defaultEnabled: boolean,
  nextEnabled: boolean,
): BotCapabilityPolicy | null {
  const id = skillId.trim();
  if (!id) return normalizeBotCapabilityPolicy(policy);
  const enabledSkillIds = dedupCapabilityIds(policy?.enabledSkillIds).filter((item) => item !== id);
  const disabledSkillIds = dedupCapabilityIds(policy?.disabledSkillIds).filter((item) => item !== id);
  if (nextEnabled !== defaultEnabled) {
    if (nextEnabled) enabledSkillIds.push(id);
    else disabledSkillIds.push(id);
  }
  return normalizeBotCapabilityPolicy({
    ...policy,
    enabledSkillIds,
    disabledSkillIds,
  });
}

export function toggleBotMcpOverride(
  policy: BotCapabilityPolicy | null | undefined,
  mcpId: string,
  defaultEnabled: boolean,
  nextEnabled: boolean,
): BotCapabilityPolicy | null {
  const id = mcpId.trim();
  if (!id) return normalizeBotCapabilityPolicy(policy);
  const enabledMcpIds = dedupCapabilityIds(policy?.enabledMcpIds).filter((item) => item !== id);
  const disabledMcpIds = dedupCapabilityIds(policy?.disabledMcpIds).filter((item) => item !== id);
  if (nextEnabled !== defaultEnabled) {
    if (nextEnabled) enabledMcpIds.push(id);
    else disabledMcpIds.push(id);
  }
  return normalizeBotCapabilityPolicy({
    ...policy,
    enabledMcpIds,
    disabledMcpIds,
  });
}


export interface RuntimePoolSlot {
  readonly instanceId: string;
  readonly manifestId: string;
  readonly state: 'busy' | 'idle';
  readonly pid: number;
  readonly idleSinceMs: number | null;
  readonly expiresAtMs: number | null;
  readonly activeTurns: number;
}

export interface RuntimePoolStatus {
  readonly slots: readonly RuntimePoolSlot[];
}

export type RuntimePoolReleaseInput = { readonly instanceId: string } | { readonly all: true };

export interface RuntimePoolReleaseResult {
  readonly releasedCount: number;
  readonly skippedBusyCount: number;
}
