/** Handoff choices are session-scoped decisions, never conversational answers. */
export type HandoffAction = 'merge_now' | 'defer' | 'recheck_target'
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
  readonly confirmDiscard?: boolean;
}

export interface HandoffSnapshot {
  readonly repoId?: string;
  readonly targetBranch?: string;
  readonly targetTip?: string;
  readonly baseRef?: string;
  readonly baseCommit?: string;
  readonly baseDiverged?: boolean;
  readonly stoppedReason?: string;
  readonly dirtySummary?: { modifiedCount: number; untrackedCount: number; unfinishedGitOp?: string | null };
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
    | 'rejected' | 'deferred' | 'discarded' | 'repairing' | 'failed';
  readonly operationId?: string;
  readonly reason?: string;
  readonly detail?: string;
  readonly handoff?: HandoffSnapshot;
  readonly replayed?: boolean;
}

export function handoffReason(reason?: string) {
  switch (reason) {
    case 'target_workspace_dirty':
    case 'target_checkout_dirty': return 'dirty';
    case 'merge_conflict': return 'conflict';
    case 'target_branch_changed':
    case 'target_tip_changed':
    case 'target_branch_moved': return 'changed';
    case 'worktree_dirty': return 'worktree';
    case 'candidate_evidence_missing':
    case 'handoff_evidence_required': return 'evidence';
    case 'git_merge_failed': return 'failed';
    case 'handoff_confirmation_required':
    case 'acceptance_required': return 'ready';
    default: return 'unknown';
  }
}

export function handoffActions(status?: string, reason?: string): readonly HandoffAction[] {
  if (status === 'stopped') {
    const kind = handoffReason(reason);
    if (kind === 'conflict') return ['resolve_conflict_in_task', 'handle_manually', 'discard_changes'];
    if (kind !== 'ready') return ['recheck_target', 'defer'];
  }
  return ['merge_now', 'defer'];
}

export function handoffTarget(snapshot?: HandoffSnapshot | null, binding?: HandoffSnapshot | null) {
  return snapshot?.targetBranch?.trim() || binding?.targetBranch?.trim() || undefined;
}
