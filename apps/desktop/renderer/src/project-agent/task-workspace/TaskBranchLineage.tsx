import type { I18nRuntime } from '@peer-agent/i18n';
import type { WorkSessionDeliveryBinding } from '@peer-agent/protocol';
import { PeerIcon } from '../../ui/icons';
import '../styles/task-branch-lineage.css';

function baseline(binding: WorkSessionDeliveryBinding) {
  return `${binding.targetBranch ?? ''}${binding.baseCommit ? `@${binding.baseCommit.slice(0, 8)}` : ''}`;
}

function isolationLabel(binding: WorkSessionDeliveryBinding, i18n: I18nRuntime) {
  if (binding.executionIsolation === 'worktree') return i18n.t('projectAgent.lineage.worktree');
  if (binding.executionIsolation === 'none') return i18n.t('projectAgent.lineage.main');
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

export function TaskBranchLineage({ binding, workspacePath, i18n, onOpen }: {
  readonly binding?: WorkSessionDeliveryBinding;
  readonly workspacePath?: string;
  readonly i18n: I18nRuntime;
  readonly onOpen: () => void;
}) {
  if (!binding) return null;
  const base = baseline(binding);
  const isolation = isolationLabel(binding, i18n);
  if (!base && !binding.taskBranch && !isolation) return null;
  const repo = childRepositoryName(binding.targetWorkspacePath, workspacePath);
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
  </div>;
}

export function TaskBranchLineageDetails({ binding, i18n }: {
  readonly binding?: WorkSessionDeliveryBinding;
  readonly i18n: I18nRuntime;
}) {
  if (!binding) return null;
  const base = baseline(binding);
  const isolation = isolationLabel(binding, i18n);
  return <>
    {isolation ? <div><dt>{i18n.t('projectAgent.lineage.isolation')}</dt><dd>{isolation}</dd></div> : null}
    {base ? <div><dt>{i18n.t('projectAgent.lineage.base')}</dt><dd><code title={binding.baseCommit}>{base}</code></dd></div> : null}
    {binding.taskBranch || binding.executionIsolation === 'none' ? <div>
      <dt>{i18n.t('projectAgent.lineage.branch')}</dt>
      <dd>{binding.taskBranch ? <code>{binding.taskBranch}</code> : i18n.t('projectAgent.lineage.noIndependentBranch')}</dd>
    </div> : null}
    {binding.executionIsolation === 'worktree' && binding.worktreePath ? <div>
      <dt>{i18n.t('projectAgent.lineage.worktreePath')}</dt>
      <dd><code title={binding.worktreePath}>{binding.worktreePath}</code></dd>
    </div> : null}
  </>;
}
