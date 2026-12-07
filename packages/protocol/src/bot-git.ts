/** User-requested desktop Git operations on a registered Bot workspace. */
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
export interface BotGitOverviewRequest extends BotGitWorkspaceRequest { readonly refresh?: true }
export interface BotGitRepositoryRequest extends BotGitWorkspaceRequest { readonly repoKey: string }
export interface BotGitSwitchRequest extends BotGitRepositoryRequest { readonly branch: string }
export interface BotGitCreateRequest extends BotGitRepositoryRequest { readonly name: string; readonly startPoint: string }
export interface BotGitSetBaseRequest extends BotGitRepositoryRequest { readonly baseRef: string }

export interface BotGitBaselineCandidate {
  readonly name: string;
  readonly kind: 'remote' | 'local';
  readonly committerDate: number;
}

export type BotGitErrorCode = 'invalid_workspace' | 'invalid_repository' | 'invalid_branch' | 'invalid_start_point'
  | 'branch_missing' | 'branch_exists' | 'branch_in_use' | 'worktree_conflict' | 'repository_busy'
  | 'external_filter' | 'outcome_unknown' | 'git_unavailable' | 'resource_unavailable';

export type BotGitResult<T> = ({ readonly ok: true } & T) | { readonly ok: false; readonly code: BotGitErrorCode };
export type BotGitOverview = BotGitResult<{
  readonly mode: 'none' | 'single' | 'multi';
  readonly repos: readonly BotGitRepository[];
  readonly defaultBases?: Readonly<Record<string, string>>;
}>;
export type BotGitBranches = BotGitResult<{
  readonly current: string | null;
  readonly defaultRef: string | null;
  readonly localBranches: readonly string[];
  readonly remoteBranches: readonly string[];
  readonly candidates?: readonly BotGitBaselineCandidate[];
}>;
export type BotGitMutation = BotGitResult<{ readonly branch: string }>;
export type BotGitSetBaseResult = BotGitResult<{ readonly baseRef: string }>;
