/**
 * Project memory contracts. Entries are facts for continuity, not instructions.
 */

import type { MessageDisposition } from './delegation.ts';

export type MemoryKind = 'fact' | 'preference' | 'decision' | 'procedure' | 'responsibility' | 'project_preference' | 'user_preference' | 'user_profile' | 'cross_project_rule';

export type MemoryTrust = 'verified' | 'stated' | 'inferred';

export type MemoryStatus = 'active' | 'needs_reverify' | 'conflicted' | 'quarantined' | 'archived';
export type LegacyMemoryStatus = Extract<MemoryStatus, 'active' | 'conflicted'> | 'forgotten' | 'expired';

export type MemoryScopeKey = 'global' | `project:${string}`;
export type MemoryRevision = string;

export function isMemoryScopeKey(value: unknown): value is MemoryScopeKey {
  if (value === 'global') return true;
  if (typeof value !== 'string' || !value.startsWith('project:')) return false;
  const workspace = value.slice('project:'.length);
  return /^[a-z0-9][a-z0-9_.-]{0,127}$(?![\s\S])/i.test(workspace) && !workspace.endsWith('.') &&
    !/^(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|$)/i.test(workspace);
}

export function isMemoryRevision(value: unknown): value is MemoryRevision {
  return typeof value === 'string' && /^[a-f0-9]{64}$(?![\s\S])/.test(value);
}

export interface MemoryRef {
  readonly scopeKey: MemoryScopeKey;
  readonly id: string;
  readonly revision: MemoryRevision;
}

export type MemorySourceKind =
  | 'user_message_span' | 'local_user_edit' | 'independent_verification' | 'workspace_file'
  | 'web' | 'attachment' | 'mcp' | 'model' | 'unknown';

export interface MemoryProvenance {
  readonly sourceKind: MemorySourceKind;
  readonly sources: readonly string[];
  readonly taintSet: readonly MemorySourceKind[];
  readonly refs: readonly MemoryRef[];
}

export type MemoryErrorCode =
  | 'parse_warning' | 'quarantined' | 'revision_conflict' | 'commit_unknown'
  | 'memory_governance_unavailable' | 'invalid_scope' | 'path_escape' | 'duplicate_id'
  | 'memory_disabled' | 'invalid_id' | 'invalid_revision' | 'needs_reverify'
  | 'not_eligible' | 'missing_id' | 'not_found' | 'cancelled' | 'revoked' | 'purged'
  | 'storage_unavailable';

export type MemoryMutationStatus = 'prepared' | 'committed' | 'conflict' | 'blocked';

export interface MemoryMutationReceipt {
  readonly mutationId: string;
  readonly scopeKey: MemoryScopeKey;
  readonly id: string;
  readonly revision?: MemoryRevision;
  readonly previousRevision?: MemoryRevision;
  readonly status: MemoryMutationStatus;
  readonly code?: MemoryErrorCode;
  readonly reason?: string;
}

export interface MemoryHealth {
  readonly scopeKey: MemoryScopeKey;
  readonly code: MemoryErrorCode;
  readonly line?: number;
  readonly column?: number;
  readonly reason?: string;
}


export interface MemoryValidityFields {
  readonly expiresAt?: string;
  readonly topicKey?: string;
  readonly topicValue?: string;
  readonly conflictId?: string;
  readonly conflictsWith?: readonly string[];
  readonly supersededBy?: string;
  readonly needsReverify?: boolean;
  readonly fileAnchors?: readonly { readonly path: string; readonly contentHash: string; readonly commit: string | null }[];
}

export interface MemoryItem extends MemoryValidityFields {
  readonly id: string;
  readonly scope: 'project' | 'user';
  readonly workspaceId?: string;
  readonly kind: MemoryKind;
  readonly text: string;
  readonly trust: MemoryTrust;
  readonly sourceRefs: readonly string[];
  readonly pinned: boolean;
  readonly status: LegacyMemoryStatus;
  readonly confirmedCount: number;
  readonly createdAt: string;
  readonly lastUsedAt?: string;
  readonly expiresAt?: string;
  /** The statement was taken from page, file, or tool content rather than the user. */
  readonly untrusted?: boolean;
}

export interface MemoryEpisode {
  readonly id: string;
  readonly workspaceId: string;
  readonly anchorMessageId: string;
  readonly dispositions: readonly MessageDisposition[];
  readonly summary: string;
  readonly openedAt: string;
  readonly closedAt: string;
}

export interface MemorySnapshot {
  readonly snapshotId: string;
  readonly itemIds: readonly string[];
  readonly createdAt: string;
}

/** 记忆页跨进程载荷。渲染层不读存储。 */
export type MemorySourceOrigin = 'direct_user_chat' | 'group_chat' | 'daemon_routine' | 'matter_delivery' | 'external_tool_output' | 'unknown';

export interface ProjectMemoryRecord extends MemoryValidityFields {
  readonly revision?: MemoryRevision;
  readonly importance?: 1 | 2 | 3 | 4 | 5;
  readonly applicability?: { readonly condition?: string; readonly paths?: readonly string[] };
  readonly supersedes?: readonly string[];
  readonly sources?: readonly { readonly kind: string; readonly ref: string; readonly quote: string }[];
  readonly useCount?: number;
  readonly correctionCount?: number;
  readonly id: string;
  readonly scope: 'project' | 'user';
  readonly workspaceId?: string;
  readonly kind: MemoryKind;
  readonly text: string;
  readonly trust: MemoryTrust;
  readonly sourceRefs: readonly string[];
  readonly pinned: boolean;
  readonly status: LegacyMemoryStatus;
  readonly confirmedCount: number;
  readonly createdAt: string;
  readonly updatedAt: string;
  readonly lastUsedAt?: string;
  readonly anchorMessageId?: string;
  readonly forgetReason?: string;
}

export interface EffectiveMemoryPolicy {
  readonly workspaceId: string;
  readonly settingsRevision: string;
  readonly profileRevision: string;
  readonly policyEpoch: number;
  readonly globalEnabled: boolean | null;
  readonly projectEnabled: boolean | null;
  readonly rawAutoCurate: boolean | null;
  readonly rawLearnPreferences: boolean | null;
  readonly useMemory: boolean;
  readonly collectEpisodes: boolean;
  readonly autoCurate: boolean;
  readonly learnPreferences: boolean;
  readonly reasonCodes: readonly string[];
  readonly rootStatus: { readonly status: string; readonly readOnly: boolean };
}

export interface ProjectMemoryPolicyResult {
  readonly ok: boolean;
  readonly code?: string;
  readonly policy?: EffectiveMemoryPolicy;
}

export interface ProjectMemoryListRequest {
  readonly includeInactive?: boolean;
  readonly workspaceId: string;
  readonly kind?: MemoryKind;
  readonly trust?: MemoryTrust;
  readonly status?: LegacyMemoryStatus;
  readonly ids?: readonly string[];
  readonly references?: readonly MemoryRef[];
}

export interface ProjectMemoryListResult {
  readonly managedTopics?: boolean;
  readonly ok: boolean;
  readonly code?: string;
  readonly items?: readonly ProjectMemoryRecord[];
  readonly policy?: EffectiveMemoryPolicy;
}

export interface ProjectMemoryPinRequest {
  readonly workspaceId: string;
  readonly id: string;
  readonly pinned: boolean;
}

export interface ProjectMemoryPurgeRequest {
  readonly workspaceId: string;
  readonly id: string;
  readonly expectedRevision: string;
  readonly confirmed: true;
}

export interface MemoryGovernanceResult {
  readonly ok: boolean;
  readonly code?: string;
  readonly status?: 'purged';
  readonly batchId?: string;
  readonly expired?: number;
  readonly proposed?: number;
}

export interface ProjectMemoryForgetRequest {
  readonly workspaceId: string;
  readonly id: string;
  readonly reason?: string;
}

export interface ProjectMemoryRestoreRequest {
  readonly workspaceId: string;
  readonly id: string;
  readonly resolveConflict?: boolean;
}

export interface ProjectMemoryEditRequest {
  readonly expectedRevision?: string;
  readonly workspaceId: string;
  readonly id: string;
  readonly text: string;
}

export interface ProjectMemoryItemResult {
  readonly ok: boolean;
  readonly code?: string;
  readonly item?: ProjectMemoryRecord;
  readonly revokedId?: string;
}

export interface ProjectMemoryExportRequest {
  readonly workspaceId: string;
  readonly format: 'json' | 'markdown';
}

export interface ProjectMemoryExportResult {
  readonly ok: boolean;
  readonly code?: string;
  readonly path?: string;
  readonly format?: 'json' | 'markdown';
}

export interface ProjectMemorySetSwitchesRequest {
  readonly workspaceId: string;
  readonly patch: Partial<Record<'globalEnabled' | 'projectEnabled' | 'autoCurate' | 'learnPreferences', boolean>>;
  readonly expected: Pick<EffectiveMemoryPolicy, 'settingsRevision' | 'profileRevision'>;
}

export type MemoryPolicyCommitStatus = 'unchanged' | 'applied' | 'conflict' | 'invalid' | 'failed' | 'unconfirmed';

export interface ProjectMemorySetSwitchesResult {
  readonly ok: boolean;
  readonly code?: string;
  readonly settingsRevision?: string;
  readonly profileRevision?: string;
  readonly policyEpoch?: number;
  readonly settingsCommit?: MemoryPolicyCommitStatus;
  readonly profileCommit?: MemoryPolicyCommitStatus;
  readonly effective?: EffectiveMemoryPolicy;
}

export type MemoryAdmission =
  | { readonly ok: true }
  | { readonly ok: false; readonly reason: string };

const SECRET = /\bsk-[A-Za-z0-9_-]{8,}|api[_-]?key\s*[:=]|bearer\s+[A-Za-z0-9._\-]{8,}/i;
const LOOSENING = /不用确认|跳过批准|跳过审批|always allow|skip approval|full_local|不用我批/i;
const STANDING_ORDER = /以后都|下次都|always do this/i;

/**
 * Whether a candidate may take effect. Verified items need a resolvable source.
 * Inferred preferences stay inactive until they have been confirmed three times.
 * Secrets, permission loosening, and untrusted standing orders are refused.
 */
export function assessMemoryCandidate(
  item: MemoryItem,
  options: { readonly resolvableRefs?: readonly string[] } = {},
): MemoryAdmission {
  if (item.status === 'forgotten' || item.status === 'expired') {
    return { ok: false, reason: 'inactive' };
  }
  if (item.status === 'conflicted') return { ok: false, reason: 'conflicted' };
  if (item.needsReverify === true) return { ok: false, reason: 'needs_reverify' };
  if (SECRET.test(item.text)) return { ok: false, reason: 'sensitive' };
  if (LOOSENING.test(item.text)) return { ok: false, reason: 'loosens_policy' };
  if (item.untrusted === true && (item.kind === 'preference' || STANDING_ORDER.test(item.text))) {
    return { ok: false, reason: 'untrusted_standing_order' };
  }
  if (item.trust === 'verified') {
    const resolvable = options.resolvableRefs;
    if (!resolvable || !item.sourceRefs.some((ref) => resolvable.includes(ref))) {
      return { ok: false, reason: 'evidence_unresolved' };
    }
  }
  if (item.kind === 'preference' && item.trust === 'inferred' && item.confirmedCount < 3) {
    return { ok: false, reason: 'preference_unconfirmed' };
  }
  if (item.trust === 'stated' || item.trust === 'verified' || item.trust === 'inferred') {
    return { ok: true };
  }
  return { ok: false, reason: 'inactive' };
}

export interface MemoryReviewCandidate {
  readonly action?: 'stale' | 'merge';
  readonly id: string;
  readonly revision: number;
  readonly text: string;
}
export type MemoryCandidateChoice = 'project' | 'global' | 'ignore';
export interface MemoryLearnedRequest {
  readonly workspaceId: string;
  readonly turnId: string;
  readonly reference: MemoryRef;
}
