/** Handoff choices are session-scoped decisions, never conversational answers. */
export type HandoffAction = 'merge_now' | 'defer' | 'recheck_target'
  | 'merge_to_base_branch' | 'publish_branch_for_pr' | 'mark_already_landed'
  | 'resolve_conflict_in_task' | 'handle_manually' | 'discard_changes';

export interface HandoffCardRequest {
  readonly workspaceId: string;
  readonly sessionId: string;
  readonly cardId: string;
  readonly questionId: string;
  readonly operationId: string;
  readonly action: HandoffAction;
  readonly expectedTargetBranch?: string;
  readonly expectedTargetTip?: string;
  readonly cleanupWorktree?: boolean;
  readonly confirmDiscard?: boolean;
}

export interface HandoffSnapshot {
  readonly status?: string;
  readonly expectedBaseBranch?: string;
  readonly baseBranchTip?: string;
  readonly branchMismatch?: boolean;
  readonly canMergeToBaseBranch?: boolean;
  readonly baseWorktreePath?: string;
  readonly alreadyLandedOn?: { ref: string; commit: string; matchKind: 'ancestor' | 'patch_equivalent' };
  readonly deliveredTargetBranch?: string;
  readonly deliveredCommit?: string;
  readonly deliveryMode?: 'direct' | 'merge' | 'isolated_base_worktree';
  readonly publishedRemote?: string;
  readonly publishedBranch?: string;
  readonly publishedCommit?: string;
  readonly compareUrl?: string;
  readonly landedRef?: string;
  readonly landedCommit?: string;
  readonly matchKind?: 'ancestor' | 'patch_equivalent';
  readonly worktreeCleaned?: boolean;
  readonly repoId?: string;
  readonly targetBranch?: string;
  readonly targetTip?: string;
  readonly taskBranch?: string;
  readonly baseRef?: string;
  readonly baseCommit?: string;
  readonly baseDiverged?: boolean;
  readonly stoppedReason?: string;
  readonly dirtySummary?: { modifiedCount: number; untrackedCount: number; trackedModified?: number; untrackedFiles?: number; unfinishedGitOp?: string | null };
  readonly conflictFiles?: readonly string[] | null;
  readonly conflictFilesTotal?: number | null;
  readonly conflictFilesTruncated?: boolean | null;
  readonly conflictFilesUnknown?: boolean;
  readonly updatedAt?: string;
}

export interface HandoffCard extends HandoffSnapshot {
  readonly matterNumber?: number;
  readonly matterId?: string;
  readonly title: string;
  readonly actions: readonly HandoffAction[];
}

export interface HandoffCardResult extends HandoffSnapshot {
  readonly ok: boolean;
  readonly handled: boolean;
  readonly status: 'ready' | 'delivered' | 'nothing_to_merge' | 'stopped' | 'reconciling'
    | 'already_landed' | 'published_branch' | 'closed_external'
    | 'rejected' | 'deferred' | 'discarded' | 'repairing' | 'failed';
  readonly operationId?: string;
  readonly reason?: string;
  readonly detail?: string;
  readonly handoff?: HandoffSnapshot;
  readonly replayed?: boolean;
}

export type HandoffReasonCategory =
  | 'mismatch'
  | 'occupied'
  | 'missing'
  | 'landed'
  | 'remoteMissing'
  | 'pushFailed'
  | 'unsaved'
  | 'occupiedClean'
  | 'dirty'
  | 'conflict'
  | 'changed'
  | 'stale'
  | 'matterClosed'
  | 'reconciling'
  | 'running'
  | 'worktreeMismatch'
  | 'cleanupFailed'
  | 'leaseRequired'
  | 'worktree'
  | 'evidence'
  | 'securityCheck'
  | 'failed'
  | 'ready'
  | 'unknown';

export function handoffReason(reason?: string): HandoffReasonCategory {
  const normalized = typeof reason === 'string' ? reason.trim().toLowerCase() : '';
  switch (normalized) {
    case 'target_branch_mismatch': return 'mismatch';
    case 'base_branch_checked_out_dirty': return 'occupied';
    case 'base_branch_missing':
    case 'target_branch_unbound': return 'missing';
    case 'already_landed': return 'landed';
    case 'publish_remote_missing': return 'remoteMissing';
    case 'publish_push_failed': return 'pushFailed';
    case 'worktree_has_uncommitted_changes': return 'unsaved';
    case 'worktree_resource_busy':
    case 'worktree_resource_lock_unavailable': return 'occupiedClean';
    case 'target_workspace_dirty':
    case 'target_checkout_dirty': return 'dirty';
    case 'merge_conflict': return 'conflict';
    case 'handoff_target_mismatch':
    case 'target_branch_changed':
    case 'target_tip_changed':
    case 'target_branch_moved': return 'changed';
    case 'stale_handoff_card':
    case 'handoff_action_not_allowed':
    case 'operation_mismatch':
    case 'worktree_already_cleaned': return 'stale';
    case 'matter_not_active':
    case 'run_closed': return 'matterClosed';
    case 'handoff_reconciliation_required': return 'reconciling';
    case 'execution_stop_unconfirmed': return 'running';
    case 'worktree_identity_mismatch':
    case 'isolation_blocked':
    case 'unsafe_worktree_path': return 'worktreeMismatch';
    case 'cleanup_failed':
    case 'worktree_cleanup_dirty':
    case 'worktree_cleanup_reconciliation_required':
    case 'worktree_cleanup_not_admitted':
    case 'worktree_remove_failed': return 'cleanupFailed';
    case 'lease_required': return 'leaseRequired';
    case 'worktree_dirty': return 'worktree';
    case 'candidate_evidence_missing':
    case 'handoff_evidence_required': return 'evidence';
    case 'lifecycle_hook_denied': return 'securityCheck';
    case 'git_merge_failed':
    case 'merge_rolled_back': return 'failed';
    case 'handoff_confirmation_required':
    case 'acceptance_required': return 'ready';
    default: return 'unknown';
  }
}

export function handoffActions(status?: string, reason?: string, mismatch = false): readonly HandoffAction[] {
  if (status === 'closed_external') return [];
  if (status === 'already_landed' || status === 'published_branch') return ['mark_already_landed'];
  const kind = handoffReason(reason);
  if (mismatch && kind !== 'conflict') return ['merge_to_base_branch', 'publish_branch_for_pr', 'recheck_target', 'mark_already_landed', 'defer', 'discard_changes'];
  if (status === 'stopped') {
    if (kind === 'conflict') return ['resolve_conflict_in_task', 'handle_manually', 'discard_changes', 'publish_branch_for_pr', 'mark_already_landed'];
    if (kind !== 'ready') return ['recheck_target', 'defer', 'publish_branch_for_pr', 'mark_already_landed'];
  }
  return ['merge_now', 'defer', 'mark_already_landed'];
}

export function handoffTarget(snapshot?: HandoffSnapshot | null, binding?: HandoffSnapshot | null) {
  return snapshot?.targetBranch?.trim() || binding?.targetBranch?.trim() || undefined;
}
