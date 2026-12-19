import type { ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { handoffReason, type MatterGit, type WorkSessionDeliveryBinding } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import '../styles/task-branch-lineage.css';

function normalizePath(path: string) {
  return path.replace(/\\/g, '/').replace(/\/+$/, '');
}

function baseline(binding: WorkSessionDeliveryBinding) {
  const reference = binding.baseRef ?? binding.targetBranch ?? '';
  const sha = binding.baseSha ?? binding.baseCommit;
  return `${reference}${sha ? `@${sha.slice(0, 8)}` : ''}`;
}

function matterGitBaseline(git: MatterGit) {
  const reference = git.baseBranch?.trim() ?? '';
  const sha = git.baseSha?.trim();
  return `${reference}${sha ? `@${sha.slice(0, 8)}` : ''}`;
}

function isolationLabel(binding: WorkSessionDeliveryBinding, i18n: I18nRuntime) {
  if (binding.isolationDiagnostic) return i18n.t('projectAgent.lineage.blocked');
  const effective = binding.effectiveIsolation ?? binding.executionIsolation;
  if (effective === 'worktree') return i18n.t('projectAgent.lineage.worktree');
  if (effective === 'none') return i18n.t('projectAgent.lineage.main');
}

function matterGitIsolationLabel(isolation: string | null | undefined, i18n: I18nRuntime, detailed = false) {
  const value = isolation?.trim();
  if (!value) return undefined;
  if (value === 'shared' || value === 'main_workspace' || value === 'none') {
    return i18n.t('projectAgent.lineage.main');
  }
  if (detailed && value === 'worktree') return i18n.t('projectAgent.lineage.worktree');
  return value;
}

function childRepositoryName(target: string | undefined, workspace: string | undefined) {
  if (!target || !workspace) return undefined;
  const root = normalizePath(workspace);
  const folder = normalizePath(target);
  if (!folder.startsWith(`${root}/`)) return undefined;
  const child = folder.slice(root.length + 1);
  return child && !child.includes('/') ? child : undefined;
}

function shortRepositoryName(target: string | null | undefined, workspace: string | undefined) {
  const raw = target?.trim();
  if (!raw || raw === '.') return undefined;
  const folder = normalizePath(raw);
  if (!folder) return undefined;
  if (workspace) {
    const root = normalizePath(workspace.trim());
    if (root && folder === root) return undefined;
  }
  const last = folder.split('/').at(-1)?.trim();
  return last && last !== '.' ? last : undefined;
}

function hasMatterGitFields(git?: MatterGit | null): git is MatterGit {
  if (!git) return false;
  return Boolean(
    git.repo?.trim()
    || git.baseBranch?.trim()
    || git.baseSha?.trim()
    || git.taskBranch?.trim()
    || git.isolation?.trim(),
  );
}

export function TaskBranchLineage({ binding, matterGit, workspaceBinding, workspacePath, i18n, onOpen, accessory }: {
  readonly binding?: WorkSessionDeliveryBinding;
  readonly matterGit?: MatterGit | null;
  readonly workspaceBinding?: 'git_worktree' | 'in_place';
  readonly workspacePath?: string;
  readonly i18n: I18nRuntime;
  readonly onOpen: () => void;
  readonly accessory?: ReactNode;
}) {
  // Non-git_worktree (in_place) tasks never display a fake Git branch lineage bar (ADR 164 §5.3).
  if (workspaceBinding === 'in_place') {
    return accessory ? <div className="task-origin-bar">{accessory}</div> : null;
  }
  if (hasMatterGitFields(matterGit)) {
    const repo = shortRepositoryName(matterGit.repo, workspacePath);
    const fullRepo = matterGit.repo?.trim() || undefined;
    const base = matterGitBaseline(matterGit);
    const taskBranch = matterGit.taskBranch?.trim() || undefined;
    const isolation = matterGitIsolationLabel(matterGit.isolation, i18n);
    if (!repo && !fullRepo && !base && !taskBranch && !isolation) {
      return accessory ? <div className="task-origin-bar">{accessory}</div> : null;
    }
    const branchPair = base && taskBranch ? `${base} → ${taskBranch}` : (base || taskBranch);
    const tooltip = [fullRepo, branchPair, isolation].filter(Boolean).join(' · ');
    return <div className="task-branch-lineage">
      <button type="button" className="task-branch-lineage-trigger" onClick={onOpen} title={tooltip}>
        <PeerIcon name="gitBranch" size={14} />
        {repo ? <bdi className="task-branch-lineage-repo">{repo}</bdi> : null}
        {repo && (base || taskBranch) ? <span className="task-branch-lineage-sep" aria-hidden="true">·</span> : null}
        {base ? <bdi className="task-branch-lineage-ref">{base}</bdi> : null}
        {base && taskBranch ? <PeerIcon name="arrowRight" size={13} /> : null}
        {taskBranch ? <bdi className="task-branch-lineage-ref">{taskBranch}</bdi> : null}
        {isolation ? <span className="task-branch-lineage-isolation" data-separated={Boolean(repo || base || taskBranch)}>{isolation}</span> : null}
      </button>
      {accessory}
    </div>;
  }
  if (!binding) return accessory ? <div className="task-origin-bar">{accessory}</div> : null;
  const base = baseline(binding);
  const isolation = isolationLabel(binding, i18n);
  if (!base && !binding.taskBranch && !isolation) {
    return accessory ? <div className="task-origin-bar">{accessory}</div> : null;
  }
  const repo = binding.repoKey && binding.repoKey !== '.'
    ? binding.repoKey : childRepositoryName(binding.targetWorkspacePath, workspacePath);
  const fullRepo = binding.repoRoot ?? binding.targetWorkspacePath ?? repo;
  return <div className="task-branch-lineage">
    <button type="button" className="task-branch-lineage-trigger" onClick={onOpen}
      title={[fullRepo, base, binding.taskBranch, isolation].filter(Boolean).join(' · ')}>
      <PeerIcon name="gitBranch" size={14} />
      {repo ? <bdi className="task-branch-lineage-repo">{repo}</bdi> : null}
      {repo && (base || binding.taskBranch) ? <span className="task-branch-lineage-sep" aria-hidden="true">·</span> : null}
      {base ? <bdi className="task-branch-lineage-ref">{base}</bdi> : null}
      {base && binding.taskBranch ? <PeerIcon name="arrowRight" size={13} /> : null}
      {binding.taskBranch ? <bdi className="task-branch-lineage-ref">{binding.taskBranch}</bdi> : null}
      {isolation ? <span className="task-branch-lineage-isolation" data-separated={Boolean(repo || base || binding.taskBranch)}>{isolation}</span> : null}
    </button>
    {accessory}
  </div>;
}

export function TaskBranchLineageDetails({ binding, matterGit, workspaceBinding, i18n }: {
  readonly binding?: WorkSessionDeliveryBinding;
  readonly matterGit?: MatterGit | null;
  readonly workspaceBinding?: 'git_worktree' | 'in_place';
  readonly i18n: I18nRuntime;
}) {
  if (workspaceBinding === 'in_place') return null;
  if (!binding) {
    if (!hasMatterGitFields(matterGit)) return null;
    const repo = matterGit.repo?.trim() || undefined;
    const base = matterGitBaseline(matterGit);
    const taskBranch = matterGit.taskBranch?.trim() || undefined;
    const isolation = matterGitIsolationLabel(matterGit.isolation, i18n, true);
    return <>
      {isolation ? <div><dt>{i18n.t('projectAgent.lineage.isolation')}</dt><dd>{isolation}</dd></div> : null}
      {repo ? <div><dt>{i18n.t('projectAgent.lineage.repo')}</dt><dd><code title={repo}>{repo}</code></dd></div> : null}
      {base ? <div><dt>{i18n.t('projectAgent.lineage.base')}</dt><dd><code title={matterGit.baseSha ?? undefined}>{base}</code></dd></div> : null}
      {taskBranch ? <div><dt>{i18n.t('projectAgent.lineage.branch')}</dt><dd><code>{taskBranch}</code></dd></div> : null}
    </>;
  }
  const base = baseline(binding);
  const isolation = isolationLabel(binding, i18n);
  const closed = binding.deliveryHandoff?.status === 'closed_external' ? binding.deliveryHandoff : undefined;
  const diagnostic = binding.isolationDiagnostic;
  const requested = binding.requestedIsolation;
  const repo = binding.repoRoot ?? diagnostic?.repoInput ?? matterGit?.repo?.trim() ?? undefined;
  const requestedLabel = requested === 'auto' ? i18n.t('projectAgent.lineage.auto')
    : requested === 'worktree' ? i18n.t('projectAgent.lineage.worktree') : i18n.t('projectAgent.lineage.main');
  return <>
    {requested ? <div><dt>{i18n.t('projectAgent.lineage.requested')}</dt><dd>{requestedLabel}</dd></div> : null}
    {requested || isolation ? <div>
      <dt>{i18n.t(requested ? 'projectAgent.lineage.effective' : 'projectAgent.lineage.isolation')}</dt>
      <dd>{diagnostic ? i18n.t('projectAgent.lineage.unverified') : isolation}</dd>
    </div> : null}
    {repo ? <div><dt>{i18n.t('projectAgent.lineage.repo')}</dt><dd><code>{repo}</code></dd></div> : null}
    {binding.baseRef && binding.targetBranch !== undefined ? <div>
      <dt>{i18n.t('projectAgent.lineage.targetBranch')}</dt>
      <dd>{binding.targetBranch ? <code>{binding.targetBranch}</code> : i18n.t('projectAgent.lineage.detached')}</dd>
    </div> : null}
    {base ? <div><dt>{i18n.t('projectAgent.lineage.base')}</dt><dd><code title={binding.baseSha ?? binding.baseCommit}>{base}</code></dd></div> : null}
    {binding.taskBranch || binding.executionIsolation === 'none' ? <div>
      <dt>{i18n.t('projectAgent.lineage.branch')}</dt>
      <dd>{binding.taskBranch ? <code>{binding.taskBranch}</code> : i18n.t('projectAgent.lineage.noIndependentBranch')}</dd>
    </div> : null}
    {binding.executionIsolation === 'worktree' && binding.worktreePath ? <div>
      <dt>{i18n.t('projectAgent.lineage.worktreePath')}</dt>
      <dd><code title={binding.worktreePath}>{binding.worktreePath}</code></dd>
    </div> : null}
    {binding.deliveryHandoff ? <div>
      <dt>{i18n.t('projectAgent.lineage.handoff')}</dt>
      <dd>{i18n.t(({
        already_landed: 'projectAgent.handoff.already_landed',
        published_branch: 'projectAgent.handoff.published_branch',
        closed_external: 'projectAgent.handoff.closed_external',
        delivered: 'projectAgent.lineage.delivered',
        nothing_to_merge: 'projectAgent.lineage.nothingToMerge',
        stopped: 'projectAgent.lineage.handoffStopped',
        reconciling: 'projectAgent.lineage.reconciling',
      } as const)[binding.deliveryHandoff.status])}
        {binding.deliveryHandoff.reason ? <> · {i18n.t(`projectAgent.handoff.${handoffReason(binding.deliveryHandoff.reason)}`)}</> : null}
        {closed?.landedRef && <> · <code>{closed.landedRef}</code></>}
        {closed?.landedCommit && <> · <code>{closed.landedCommit}</code></>}
        {closed?.matchKind && <> · {i18n.t(closed.matchKind === 'ancestor' ? 'projectAgent.handoff.ancestor' : 'projectAgent.handoff.equivalent')}</>}
        {closed?.worktreeCleaned !== undefined && !binding.worktreeCleanup && <> · {i18n.t(closed.worktreeCleaned ? 'projectAgent.handoff.cleaned' : 'projectAgent.handoff.retained')}</>}
        {closed?.updatedAt && <> · <time dateTime={closed.updatedAt}>{closed.updatedAt}</time></>}
      </dd>
    </div> : null}
    {binding.worktreeCleanup ? <div>
      <dt>{i18n.t('projectAgent.lineage.cleanup')}</dt>
      <dd>{i18n.t(binding.worktreeCleanup.status === 'cleaned' ? 'projectAgent.lineage.cleaned' : 'projectAgent.lineage.reconciling')}</dd>
    </div> : null}
    {(binding.effectiveIsolation === 'worktree' || diagnostic?.dirtyNotice) && binding.mainTreeDirty ? <div>
      <dt>{i18n.t('projectAgent.lineage.repo')}</dt><dd>{i18n.t('projectAgent.lineage.dirty')}</dd>
    </div> : null}
    {binding.effectiveIsolation === 'worktree' && binding.mainTreeDirty === null ? <div>
      <dt>{i18n.t('projectAgent.lineage.repo')}</dt><dd>{i18n.t('projectAgent.lineage.dirtyUnknown')}</dd>
    </div> : null}
    {diagnostic ? <div>
      <dt>{i18n.t('projectAgent.lineage.diagnostic')}</dt>
      <dd><code>{diagnostic.stage} / {diagnostic.reasonCode}</code><br />
        {i18n.t(diagnostic.reasonCode === 'needs-target' ? 'projectAgent.lineage.selectTarget' : 'projectAgent.lineage.retry')}
      </dd>
    </div> : null}
    {diagnostic?.candidates?.length ? <div>
      <dt>{i18n.t('projectAgent.lineage.candidates')}</dt>
      <dd><code>{diagnostic.candidates.map(candidate => candidate.repoKey).join(', ')}</code></dd>
    </div> : null}
  </>;
}
