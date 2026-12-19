import type { BotGitBaselineCandidate, BotGitRepository } from '@peer-agent/protocol';

const LIVE_STATUS = new Set(['running', 'starting', 'verifying', 'stopping']);
const WAIT_STATUS = new Set(['queued', 'waiting_user', 'waiting_agent', 'blocked', 'paused', 'awaiting_outcome', 'result_ready']);
const DEV_BASE = /^origin\/PeerAgent\/dev\//;
const TRAIN_BASE = /^origin\/PeerAgent\/rc-.+-train$/;

export interface ManagedWorktreeView {
  readonly sessionId: string;
  readonly repoKey: string;
  readonly repoName: string;
  readonly branch: string;
  readonly baseRef: string;
  readonly live: boolean;
  readonly changedCount: number | null;
}

export function shortBaseName(reference: string | null | undefined) {
  return (reference ?? '').replace(/^origin\//, '');
}

export function effectiveBase(repo: Pick<BotGitRepository, 'repoKey' | 'defaultRef'>, bases: Readonly<Record<string, string>> | undefined) {
  return bases?.[repo.repoKey] || repo.defaultRef || '';
}

export function chipMessage(activeCount: number, repoCount: number, baseName: string) {
  if (activeCount > 0) return { key: 'projectAgent.git.worktrees' as const, count: activeCount, live: true, plain: '' };
  if (repoCount > 1) return { key: 'projectAgent.git.repoChip' as const, count: repoCount, live: false, plain: '' };
  return { key: '' as const, count: 0, live: false, plain: baseName };
}

function record(value: unknown) {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

export function projectManagedWorktrees(rows: readonly unknown[], repoNames: Readonly<Record<string, string>>): ManagedWorktreeView[] {
  const views: ManagedWorktreeView[] = [];
  for (const row of rows) {
    const session = record(row);
    const binding = record(session?.deliveryBinding);
    const sessionId = typeof session?.sessionId === 'string' ? session.sessionId : '';
    const status = typeof session?.status === 'string' ? session.status : '';
    if (!sessionId || !binding) continue;
    const isolation = binding.effectiveIsolation ?? binding.executionIsolation;
    const worktreePath = typeof binding.worktreePath === 'string' ? binding.worktreePath : '';
    const main = typeof binding.repoRoot === 'string' ? binding.repoRoot
      : typeof binding.targetWorkspacePath === 'string' ? binding.targetWorkspacePath : '';
    const cleanup = record(binding.worktreeCleanup);
    if (isolation !== 'worktree' || !worktreePath || (main && worktreePath === main) || cleanup?.status === 'cleaned') continue;
    const live = LIVE_STATUS.has(status);
    if (!live && !WAIT_STATUS.has(status)) continue;
    const branch = typeof binding.taskBranch === 'string' ? binding.taskBranch : '';
    if (!branch) continue;
    const repoKey = typeof binding.repoKey === 'string' && binding.repoKey ? binding.repoKey : '.';
    const report = record(session?.report);
    const changedCount = report && Array.isArray(report.changedFiles) ? report.changedFiles.length : null;
    views.push({
      sessionId,
      repoKey,
      repoName: repoNames[repoKey] || (repoKey === '.' ? repoKey : repoKey),
      branch,
      baseRef: typeof binding.baseRef === 'string' ? binding.baseRef : '',
      live,
      changedCount,
    });
  }
  return views.sort((a, b) => Number(b.live) - Number(a.live) || a.repoName.localeCompare(b.repoName) || a.branch.localeCompare(b.branch));
}

function tier(row: BotGitBaselineCandidate, defaultRef: string | null) {
  if (row.kind !== 'remote') return 4;
  if (defaultRef && row.name === defaultRef) return 0;
  if (DEV_BASE.test(row.name)) return 1;
  if (TRAIN_BASE.test(row.name)) return 2;
  return 3;
}

/** Remote-tracking refs fill the first screen. Local branches appear only when the search hits them, plus the current selection. */
export function visibleBaselines(
  candidates: readonly BotGitBaselineCandidate[],
  query: string,
  defaultRef: string | null,
  selected: string,
) {
  const needle = query.trim().toLowerCase();
  const rows = candidates.filter(row => {
    if (needle) return row.name.toLowerCase().includes(needle);
    return row.kind === 'remote' || row.name === selected;
  });
  return [...rows].sort((a, b) => {
    const rank = tier(a, defaultRef) - tier(b, defaultRef);
    if (rank) return rank;
    if (a.committerDate !== b.committerDate) return b.committerDate - a.committerDate;
    return a.name.localeCompare(b.name);
  });
}
