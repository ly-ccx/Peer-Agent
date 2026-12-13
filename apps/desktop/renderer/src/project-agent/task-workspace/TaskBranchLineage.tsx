import type { ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { handoffReason, type WorkSessionDeliveryBinding } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import '../styles/task-branch-lineage.css';

function baseline(binding: WorkSessionDeliveryBinding) {
  const reference = binding.baseRef ?? binding.targetBranch ?? '';
  const sha = binding.baseSha ?? binding.baseCommit;
  return `${reference}${sha ? `@${sha.slice(0, 8)}` : ''}`;
}

function isolationLabel(binding: WorkSessionDeliveryBinding, i18n: I18nRuntime) {
  if (binding.isolationDiagnostic) return i18n.t('projectAgent.lineage.blocked');
  const effective = binding.effectiveIsolation ?? binding.executionIsolation;
  if (effective === 'worktree') return i18n.t('projectAgent.lineage.worktree');
  if (effective === 'none') return i18n.t('projectAgent.lineage.main');
}

function childRepositoryName(target: string | undefined, workspace: string | undefined) {
  if (!target || !workspace) return undefined;
  const normalize = (path: string) => path.replace(/\\/g, '/').replace(/\/+$/, '');
  const root = normalize(workspace);
  const folder = normalize(target);
  if (!folder.startsWith(`${root}/`)) return undefined;
  const child = folder.slice(root.length + 1);
  return child && !child.includes('/') ? child : undefined;
}

export function TaskBranchLineage({ binding, workspacePath, i18n, onOpen, accessory }: {
  readonly binding?: WorkSessionDeliveryBinding;
  readonly workspacePath?: string;
  readonly i18n: I18nRuntime;
  readonly onOpen: () => void;
  readonly accessory?: ReactNode;
}) {
  if (!binding) return accessory ? <div className="task-origin-bar">{accessory}</div> : null;
  const base = baseline(binding);
  const isolation = isolationLabel(binding, i18n);
  if (!base && !binding.taskBranch && !isolation) {
    return accessory ? <div className="task-origin-bar">{accessory}</div> : null;
  }
  const repo = binding.repoKey && binding.repoKey !== '.'
    ? binding.repoKey : childRepositoryName(binding.targetWorkspacePath, workspacePath);
  return <div className="task-branch-lineage">
    <button type="button" className="task-branch-lineage-trigger" onClick={onOpen}
      title={[repo, base, binding.taskBranch, isolation].filter(Boolean).join(' · ')}>
      <PeerIcon name="gitBranch" size={14} />
      {repo ? <bdi>{repo}</bdi> : null}
      {base ? <bdi className="task-branch-lineage-ref">{base}</bdi> : null}
      {base && binding.taskBranch ? <PeerIcon name="arrowRight" size={13} /> : null}
      {binding.taskBranch ? <bdi className="task-branch-lineage-ref">{binding.taskBranch}</bdi> : null}
      {isolation ? <span className="task-branch-lineage-isolation" data-separated={Boolean(repo || base || binding.taskBranch)}>{isolation}</span> : null}
    </button>
    {accessory}
  </div>;
}

export function TaskBranchLineageDetails({ binding, i18n }: {
  readonly binding?: WorkSessionDeliveryBinding;
  readonly i18n: I18nRuntime;
}) {
  if (!binding) return null;
  const base = baseline(binding);
  const isolation = isolationLabel(binding, i18n);
  const closed = binding.deliveryHandoff?.status === 'closed_external' ? binding.deliveryHandoff : undefined;
  const diagnostic = binding.isolationDiagnostic;
  const requested = binding.requestedIsolation;
  const repo = binding.repoRoot ?? diagnostic?.repoInput;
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
