export interface WorkPanelGitEntry {
  readonly path: string;
  readonly index: string;
  readonly worktree: string;
  readonly conflicted: boolean;
  /** Workspace-relative; omitted for absent or out-of-scope files. */
  readonly openPath?: string;
}

export type WorkPanelGitStatus =
  | { readonly kind: 'not-git' | 'unavailable' | 'invalid-workspace'; readonly isGitRepo: false; readonly observedAt: string }
  | {
    readonly kind: 'status';
    readonly isGitRepo: true;
    readonly repoRoot: string;
    readonly branch: string | null;
    readonly headShort: string | null;
    readonly detached: boolean;
    readonly unborn: boolean;
    readonly clean: boolean | null;
    readonly filtersDisabled: boolean;
    readonly changedCount: number;
    readonly stagedCount: number;
    readonly unstagedCount: number;
    readonly untrackedCount: number;
    readonly entries: readonly WorkPanelGitEntry[];
    readonly truncated: boolean;
    readonly totalEntries: number;
    readonly observedAt: string;
  };

export interface BotGitRepository {
  readonly repoKey: string;
  readonly name: string;
  readonly branch: string | null;
  readonly detached: boolean;
  readonly unborn: boolean;
  readonly headShort: string | null;
  readonly upstream: string | null;
  readonly defaultRef: string | null;
  readonly compareRef: string | null;
  readonly ahead: number | null;
  readonly behind: number | null;
  readonly changedCount: number;
  readonly stagedCount: number;
  readonly unstagedCount: number;
  readonly untrackedCount: number;
  readonly clean: boolean | null;
}

export interface BotGitWorkspaceRequest { readonly workspaceId: string }
export interface BotGitRepositoryRequest extends BotGitWorkspaceRequest { readonly repoKey: string }
export interface BotGitSwitchRequest extends BotGitRepositoryRequest { readonly branch: string }
export interface BotGitCreateRequest extends BotGitRepositoryRequest { readonly name: string; readonly startPoint: string }

export type BotGitErrorCode = 'invalid_workspace' | 'invalid_repository' | 'invalid_branch' | 'invalid_start_point'
  | 'branch_missing' | 'branch_exists' | 'branch_in_use' | 'worktree_conflict' | 'repository_busy'
  | 'external_filter' | 'outcome_unknown' | 'git_unavailable';

export type BotGitResult<T> = ({ readonly ok: true } & T) | { readonly ok: false; readonly code: BotGitErrorCode };
export type BotGitOverview = BotGitResult<{
  readonly mode: 'none' | 'single' | 'multi';
  readonly repos: readonly BotGitRepository[];
}>;
export type BotGitBranches = BotGitResult<{
  readonly current: string | null;
  readonly defaultRef: string | null;
  readonly localBranches: readonly string[];
  readonly remoteBranches: readonly string[];
}>;
export type BotGitMutation = BotGitResult<{ readonly branch: string }>;
