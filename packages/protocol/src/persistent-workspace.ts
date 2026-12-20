import type { GroupChatChanged, GroupChatMeta, GroupChatSend, GroupChatSendReceipt, GroupChatView, GroupChatWindow } from './group-chat.ts';
import type { Routine, RoutineChanged, RoutineDefinition, RoutineListItem, RoutineRun, RoutineRunStatus, RoutineTargetKind } from './routine.ts';
import type { MemoryRef } from './memory.ts';

export interface WorkspaceFailure {
  readonly ok: false;
  readonly code: string;
  readonly revision?: number | string | null;
  readonly policyRevision?: number;
  readonly diagnostic?: { readonly field: string; readonly line: number; readonly kind: string };
  readonly matterRef?: PageMatterRef;
}

type Result<T> = ({ readonly ok: true } & T) | WorkspaceFailure;
type Wire<P, R> = { readonly params: P; readonly result: Result<R> };
type Empty = Record<string, never>;
export type IndexQuery = { readonly cursor?: string; readonly limit?: number };
export type IndexWindow<T> = { readonly items: readonly T[]; readonly nextCursor: string | null; readonly snapshotRevision: string };

export type PresenceEntityKind = 'bot' | 'group';
export type PresenceState = 'idle' | 'working' | 'needs_you' | 'blocked' | 'done_recent';
export interface PresenceSnapshot {
  readonly entityId: string;
  readonly entityKind: PresenceEntityKind;
  readonly state: PresenceState;
  readonly activitySummary: string;
  readonly activeMatterCount: number;
  readonly pendingApprovalCount: number;
  readonly activeRunCount: number;
  readonly sourceLabel?: string;
  readonly completionId?: string;
  readonly updatedAt: string;
  readonly revision: number;
}
export type PresenceChanged = Pick<PresenceSnapshot, 'entityId' | 'entityKind' | 'state' | 'revision'> & { readonly serverGeneration: string };

export type VaultBotScope = { readonly kind: 'global' } | { readonly kind: 'bot'; readonly botId: string };
export interface VaultRepoIdentity { readonly path: string; readonly repositoryKey: string }
export type VaultScopeConstraint =
  | { readonly kind: 'exact_path' | 'subtree'; readonly path: string }
  | { readonly kind: 'repo_identity'; readonly repository: VaultRepoIdentity }
  | { readonly kind: 'page_id'; readonly pageId: string }
  | { readonly kind: 'structured_command'; readonly repository: VaultRepoIdentity; readonly command: 'git_query'; readonly argumentPrefix: readonly ('snapshot' | 'status' | 'log')[] };
export type VaultRuleDecision = 'allow_always' | 'ask_first' | 'deny';
export interface VaultApprovalRule {
  readonly id: string;
  readonly botScope: VaultBotScope;
  readonly capability: string;
  readonly scopeConstraint: VaultScopeConstraint;
  readonly decision: VaultRuleDecision;
  readonly createdAt: string;
  readonly lastMatchedAt?: string;
  readonly matchCount: number;
  readonly revision: number;
  readonly revokedAt?: string;
  readonly source: { readonly kind: 'local_user' } | { readonly kind: 'approval'; readonly approvalId: string } | { readonly kind: 'image_permission'; readonly conversationId: string; readonly expiresAt: number; readonly policyRevision?: string; readonly fileIdentity: { readonly dev: number; readonly ino: number; readonly size: number; readonly mtimeMs: number; readonly ctimeMs: number } };
}
export interface VaultTemplateSummary {
  readonly id: string;
  readonly title: string;
  readonly revision: string;
  readonly archived: boolean;
}
export type VaultTemplate = VaultTemplateSummary & { readonly content: string };
export type VaultGlobalRules = { readonly revision: string; readonly content: string };
export interface VaultSummary {
  readonly globalRules: { readonly revision: string } | WorkspaceFailure;
  readonly templates: readonly VaultTemplateSummary[];
  readonly memoryIndexes: readonly { readonly botId: string; readonly index: MemoryRef; readonly topics: readonly MemoryRef[] }[];
  readonly approvalRules: { readonly active: number; readonly revoked: number } | WorkspaceFailure;
}
export type VaultChanged = { readonly scope: VaultBotScope } & (
  | { readonly type: 'global_rules' | 'template'; readonly revision: string }
  | { readonly type: 'rule'; readonly revision: number }
);
export type BotApprovalDecision = 'allow_once' | 'allow_always' | 'deny';
export type WorkerApprovalDecision = 'allow_once' | 'allow_task' | 'deny';
export type DecideBotApproval = { readonly workspaceId: string; readonly approvalId: string; readonly selectedUploadPath?: string } & (
  | { readonly decision: 'approve' | 'reject' | 'deny' | 'cancel'; readonly duration?: 'once' | 'task' | 'denied' }
  | { readonly decision: BotApprovalDecision; readonly operationId: string; readonly expectedPolicyRevision: number | string; readonly ruleScopeOverride?: VaultScopeConstraint }
);
export type DecideBotApprovalResult = Result<{ readonly approval?: unknown; readonly ruleId?: string; readonly scopeConstraint?: VaultScopeConstraint; readonly revision?: number; readonly decisionPending?: boolean }>;

export type PageKind = 'matter_dossier' | 'document';
export type PageFormat = 'markdown' | 'html_canvas';
export type PageMatterRef = { readonly workspaceId: string; readonly matterId: string };
export type PageOrigin = PageMatterRef & { readonly kind: 'matter' };
export interface PageRecord {
  readonly id: string;
  readonly kind: PageKind;
  readonly title: string;
  readonly format?: PageFormat;
  readonly ownerBotId: string;
  readonly groupChatId?: string;
  readonly originRef?: PageOrigin;
  readonly revision: number;
  readonly updatedAt: string;
  readonly pinned: boolean;
  readonly pinRevision: number;
  readonly archived: boolean;
  readonly status?: string;
  readonly verifiedCount?: number;
  readonly checkCount?: number;
  readonly waivedCount?: number;
  readonly deliverableCount?: number;
}
export type PageWrite = { readonly operationId: string; readonly pageId: string; readonly expectedRevision: number };
export type PageContent = { readonly title: string; readonly format: PageFormat; readonly content: string };
export type PageVersion = { readonly revision: number; readonly updatedAt: string; readonly title: string; readonly format: PageFormat; readonly sha256: string; readonly archived: boolean; readonly restoredFrom: number | null };
export type PageUpdated = { readonly pageId: string; readonly revision: number; readonly reason: 'created' | 'updated' | 'restored' | 'archived' | 'pinned' };

type GroupTarget = { readonly groupChatId: string };
type GroupWrite = GroupTarget & { readonly operationId: string; readonly expectedRevision: number };
type GroupDetails = Pick<GroupChatMeta, 'title' | 'memberBotIds'> & Partial<Pick<GroupChatMeta, 'description' | 'coordinatorBotId'>>;
type RoutineWrite = { readonly routineId: string; readonly operationId: string; readonly expectedRevision: number };

export interface BrowserProfileView {
  readonly workspaceId: string;
  readonly ownerBotId: string;
  readonly profileId: string;
  readonly name: string;
}
export interface BrowserTabChoice {
  readonly targetId: string;
  readonly origin: string;
}
export type BrowserControlAction =
  | { action: 'status' | 'sessions' | 'profiles' }
  | { action: 'create_profile'; name: string }
  | { action: 'delete_profile' | 'select_profile'; profileId: string }
  | { action: 'discover'; endpointFile: string; discoveryId?: string }
  | { action: 'attach'; instanceId: string; targetId: string; ttlSeconds: number }
  | { action: 'detach' | 'revoke'; selectionId: string };
export interface BrowserSelectionView {
  readonly selectionId: string;
  readonly details: { readonly targetKind: 'explicit_attach' | 'managed_isolated'; readonly origin?: string; readonly profile?: BrowserProfileView; readonly targetId?: string; readonly profileCategory?: 'external'; readonly connectionGeneration?: number; readonly ttlSeconds?: number };
  readonly turnId?: string | null;
  readonly expiresInSeconds: number;
}
export interface BrowserControlResult {
  readonly defaultTarget?: 'embedded_workbench' | 'managed_isolated';
  readonly takeover?:
    | { readonly available: true; readonly surface: 'embedded_workbench'; readonly workspaceId: string; readonly conversationId: string }
    | { readonly available: false; readonly reason: 'TARGET_NOT_EMBEDDED' | 'NO_FOREGROUND_DESKTOP'; readonly entry: string | null };
  readonly details?: BrowserSelectionView['details'];
  readonly expiresInSeconds?: number;
  readonly deleted?: boolean;
  readonly disconnected?: boolean;
  readonly profiles?: readonly BrowserProfileView[];
  readonly profile?: BrowserProfileView;
  readonly instanceId?: string;
  readonly tabs?: readonly BrowserTabChoice[];
  readonly selectionId?: string;
  readonly session?: { readonly targetKind: string; readonly profileId: string; readonly headed: boolean } | null;
  readonly selections?: readonly BrowserSelectionView[];
}
export interface PersistentWorkspaceRpc {
  readonly 'browser.control': Wire<{ workspaceId: string; conversationId: string } & BrowserControlAction, BrowserControlResult>;
  readonly 'group.chat.list': Wire<IndexQuery & { readonly archived?: boolean }, IndexWindow<GroupChatView>>;
  readonly 'group.chat.get': Wire<GroupTarget, GroupChatView>;
  readonly 'group.chat.create': Wire<GroupDetails & { readonly operationId: string }, { readonly meta: GroupChatMeta }>;
  readonly 'group.chat.update': Wire<GroupWrite & { readonly patch: Partial<GroupDetails> }, { readonly meta: GroupChatMeta }>;
  readonly 'group.chat.archive': Wire<GroupWrite, { readonly meta: GroupChatMeta }>;
  readonly 'group.chat.window': Wire<GroupTarget & { readonly limit?: number } & (
    { readonly beforeCursor?: string; readonly afterSeq?: never } | { readonly beforeCursor?: never; readonly afterSeq: number }
  ), GroupChatWindow>;
  readonly 'group.chat.send': Wire<GroupChatSend, GroupChatSendReceipt>;
  readonly 'group.chat.cancel': Wire<GroupTarget & { readonly turnId: string; readonly scope: 'current_speaker' | 'turn' }, { readonly turnId: string; readonly status: 'cancelling' | 'completed' | 'failed' | 'cancelled' | 'unknown' }>;
  readonly 'group.chat.newConversation': Wire<GroupWrite, { readonly boundaryId: string; readonly seq: number; readonly revision: number }>;
  readonly 'routine.list': Wire<IndexQuery & { readonly targetKind?: RoutineTargetKind; readonly targetId?: string; readonly enabled?: boolean; readonly archived?: boolean }, IndexWindow<RoutineListItem> & { readonly globallyPaused: boolean }>;
  readonly 'routine.create': Wire<{ readonly definition: RoutineDefinition; readonly operationId: string }, { readonly routine: Routine }>;
  readonly 'routine.update': Wire<RoutineWrite & { readonly patch: Partial<RoutineDefinition> }, { readonly routine: Routine }>;
  readonly 'routine.toggle': Wire<RoutineWrite & { readonly enabled: boolean }, { readonly routine: Routine }>;
  readonly 'routine.run_now': Wire<RoutineWrite & { readonly retryOf?: string }, { readonly runId: string; readonly status: RoutineRunStatus }>;
  readonly 'routine.runs': Wire<IndexQuery & { readonly routineId: string }, IndexWindow<RoutineRun>>;
  readonly 'routine.delete': Wire<RoutineWrite & { readonly confirmed: true }, { readonly routine: Routine }>;

  readonly 'presence.snapshot': Wire<{ readonly entityIds?: readonly string[]; readonly entityKind?: PresenceEntityKind }, { readonly serverGeneration: string; readonly snapshots: readonly PresenceSnapshot[] }>;
  readonly 'presence.markRead': Wire<{ readonly entityId: string; readonly entityKind?: PresenceEntityKind; readonly completionId: string; readonly operationId: string }, { readonly completionId: string }>;
  readonly 'vault.summary': Wire<Empty, VaultSummary>;
  readonly 'vault.global_rules.get': Wire<Empty, VaultGlobalRules>;
  readonly 'vault.global_rules.set': Wire<{ readonly content: string; readonly expectedRevision: string; readonly operationId: string }, VaultGlobalRules>;
  readonly 'vault.templates.list': Wire<IndexQuery, IndexWindow<VaultTemplateSummary>>;
  readonly 'vault.templates.get': Wire<{ readonly templateId: string }, { readonly template: VaultTemplate }>;
  readonly 'vault.templates.save': Wire<{ readonly templateId?: string; readonly title: string; readonly content: string; readonly expectedRevision?: string; readonly operationId: string }, { readonly template: VaultTemplate }>;
  readonly 'vault.templates.delete': Wire<{ readonly templateId: string; readonly expectedRevision: string; readonly operationId: string }, { readonly template: VaultTemplateSummary }>;
  readonly 'vault.rules.list': Wire<IndexQuery & { readonly botScope?: VaultBotScope; readonly decision?: VaultRuleDecision; readonly includeRevoked?: boolean }, IndexWindow<VaultApprovalRule>>;
  readonly 'vault.rules.upsert': Wire<{ readonly rule: Pick<VaultApprovalRule, 'botScope' | 'capability' | 'scopeConstraint' | 'decision'> & { readonly id?: string }; readonly expectedRevision?: number; readonly operationId: string }, { readonly rule: VaultApprovalRule }>;
  readonly 'vault.browserGrants.revoke': Wire<{ readonly workspaceId: string; readonly conversationId: string; readonly toolCallId: string; readonly operationId: string }, { readonly revoked: true; readonly toolCallId: string }>;
  readonly 'vault.rules.revoke': Wire<{ readonly ruleId: string; readonly expectedRevision: number; readonly operationId: string }, { readonly rule: VaultApprovalRule }>;
  readonly 'page.list': Wire<IndexQuery & { readonly kind?: PageKind; readonly botId?: string; readonly groupChatId?: string; readonly pinned?: boolean; readonly query?: string }, IndexWindow<PageRecord>>;
  readonly 'page.get': Wire<{ readonly pageId: string; readonly revision?: number }, { readonly record: PageRecord } & ({ readonly version: PageVersion; readonly content: string } | { readonly matterRef: PageMatterRef })>;
  readonly 'page.create': Wire<PageContent & { readonly ownerBotId: string; readonly groupChatId?: string; readonly originRef?: PageOrigin; readonly operationId: string }, { readonly record: PageRecord; readonly hash: string }>;
  readonly 'page.update': Wire<PageWrite & ({ readonly patch: Partial<PageContent> } | { readonly restoreRevision: number }), { readonly record: PageRecord; readonly hash: string }>;
  readonly 'page.revisions': Wire<IndexQuery & { readonly pageId: string }, IndexWindow<PageVersion>>;
  readonly 'page.pin': Wire<PageWrite & { readonly pinned: boolean; readonly groupChatId?: string }, { readonly pin: { readonly pinned: boolean; readonly revision: number } }>;
  readonly 'page.archive': Wire<PageWrite, { readonly record: PageRecord; readonly hash: string }>;
}

export interface PersistentWorkspaceNotifications {
  readonly 'group.chat.changed': GroupChatChanged;
  readonly 'routine.changed': RoutineChanged;
  readonly 'presence.changed': PresenceChanged;
  readonly 'vault.changed': VaultChanged;
  readonly 'page.updated': PageUpdated;
}
