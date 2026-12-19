import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { createI18n } from '@peer-agent/i18n';
import { renderToStaticMarkup } from 'react-dom/server';
import * as jsxRuntime from 'react/jsx-runtime';
import ts from 'typescript';
import { readDrawerSession } from '../state/drawerState.ts';
import { mergeTaskDetail } from '../state/taskDetailState.ts';

const exports = {} as typeof import('./TaskBranchLineage.tsx');
const imports = {
  '@peer-agent/protocol': await import('@peer-agent/protocol'),
  'react/jsx-runtime': jsxRuntime,
  '../../ui/icons': { PeerIcon: ({ name }: { name: string }) => jsxRuntime.jsx('svg', { 'data-icon': name }) },
  '../styles/task-branch-lineage.css': {},
};
runInNewContext(ts.transpileModule(readFileSync(new URL('./TaskBranchLineage.tsx', import.meta.url), 'utf8'), {
  compilerOptions: { module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
}).outputText, { exports, require(id: keyof typeof imports) { assert.ok(Object.hasOwn(imports, id), id); return imports[id]; } });
const { TaskBranchLineage, TaskBranchLineageDetails } = exports;

const i18n = createI18n('zh-CN');
const sha = '15f4a144c2a2923997f1744f33629c61af2e8e05';
const workspacePath = '/ws';
const lineage = (deliveryBinding?: object) => readDrawerSession({ sessionId: 'task', deliveryBinding })!.deliveryBinding;
const stage = (binding: ReturnType<typeof lineage>) => renderToStaticMarkup(
  TaskBranchLineage({ binding, workspacePath, i18n, onOpen() {} }));
const details = (binding: ReturnType<typeof lineage>) => renderToStaticMarkup(
  TaskBranchLineageDetails({ binding, i18n }));

test('worktree lineage renders the stored branch names, short SHA and full detail path', () => {
  const stored = { targetBranch: 'PeerAgent/dev/0.1.0', baseCommit: sha, taskBranch: 'feat/scope',
    executionIsolation: 'worktree', targetWorkspacePath: '/ws/Peer-Agent', worktreePath: '/tmp/task' };
  assert.deepEqual(lineage({ ...stored, boundAt: 'ignored' }), stored);
  const binding = lineage(stored);
  const row = stage(binding);
  assert.match(row, /Peer-Agent/);
  assert.match(row, /PeerAgent\/dev\/0\.1\.0@15f4a144.*data-icon="arrowRight".*feat\/scope/);
  assert.match(row, /独立工作目录（Git worktree）/);
  const scope = details(binding);
  assert.match(scope, new RegExp(`title="${sha}"`));
  assert.match(scope, /切出基线.*开发分支.*工作目录路径.*\/tmp\/task/);
});

test('legacy commit-only, direct execution and empty bindings do not invent facts', () => {
  const commit = lineage({ baseCommit: sha, targetBranch: null, executionIsolation: 'invalid' });
  assert.deepEqual(commit, { baseCommit: sha });
  assert.match(stage(commit), /@15f4a144/);
  assert.doesNotMatch(stage(commit), /arrowRight|Worktree|主工作区|main/);
  const direct = lineage({ executionIsolation: 'none', targetWorkspacePath: '/ws', worktreePath: '/stale' });
  assert.match(stage(direct), /主工作区/);
  assert.match(details(direct), /无独立任务分支/);
  assert.doesNotMatch(details(direct), /\/stale|工作目录路径/);
  assert.equal(stage(lineage()), '');
  assert.equal(details(lineage({ targetBranch: '' })), '');
});

test('handoff details localize receipts and keep raw diagnostic codes out of the UI', () => {
  for (const [status, label] of [
    ['already_landed', '改动已合入基线'],
    ['published_branch', '已推送分支'],
    ['closed_external', '已另行合入并结清'],
  ]) {
    assert.ok(details(lineage({ deliveryHandoff: { status } })).includes(`<dd>${label}</dd>`), status);
  }
  const stopped = (reason: string) => details(lineage({ deliveryHandoff: { status: 'stopped', reason } }));
  assert.match(stopped('target_branch_mismatch'), /合回受阻 · 主目录分支与任务基线不一致/);
  const unknown = stopped('unrecognized_diagnostic');
  assert.match(unknown, /合回受阻 · 暂时无法合回，请查看任务详情。/);
  assert.doesNotMatch(unknown, /unrecognized_diagnostic/);
});

test('an old report cannot revive a removed delivery binding', () => {
  const live = readDrawerSession({ sessionId: 'task', sourceRevision: 'new' });
  const old = readDrawerSession({ sessionId: 'task', sourceRevision: 'old', deliveryBinding: { baseCommit: sha } });
  assert.equal(mergeTaskDetail(live, old)?.deliveryBinding, undefined);
});

test('blocked isolation shows its host diagnostic without inventing an effective mode', () => {
  const binding = lineage({
    requestedIsolation: 'worktree',
    isolationDiagnostic: { stage: 'discovery', reasonCode: 'needs-target', candidates: [
      { repoKey: 'Peer-Agent', unprojected: '/private' }, { repoKey: 'Peer-Knowledge' },
    ] },
  });
  assert.equal(binding?.effectiveIsolation, undefined);
  assert.match(stage(binding), /隔离受阻/);
  assert.match(details(binding), /请求隔离.*实际隔离.*待核验/);
  assert.match(details(binding), /discovery \/ needs-target/);
  assert.match(details(binding), /Peer-Agent, Peer-Knowledge/);
  assert.doesNotMatch(details(binding), /主工作区|private/);
});

test('verified isolation displays the selected ref and preserves detached and dirty facts', () => {
  const binding = lineage({
    requestedIsolation: 'auto', effectiveIsolation: 'worktree', targetBranch: null,
    repoRoot: '/ws/Peer-Agent', baseRef: 'origin/stable', baseSha: sha, mainTreeDirty: true,
    taskBranch: 'PeerAgent/task/fix-frozen', worktreePath: '/tmp/task',
  });
  assert.equal(binding?.targetBranch, null);
  assert.match(details(binding), /当前提交未关联到有名称的分支.*origin\/stable@15f4a144/);
  assert.match(details(binding), /主目录里未提交的改动没有带入这个独立工作目录/);
});

test('external closure retains only the recorded audit fields in task details', () => {
  const receipt = { status: 'closed_external', landedRef: 'origin/train', landedCommit: sha,
    matchKind: 'patch_equivalent', worktreeCleaned: false, updatedAt: '2026-12-13T10:15:00Z' };
  const binding = lineage({ deliveryHandoff: { ...receipt, private: 'ignored' } });
  assert.deepEqual(binding?.deliveryHandoff, receipt);
  assert.match(details(binding), new RegExp(`已另行合入并结清.*origin/train.*${sha}.*补丁等价.*工作树已保留.*2026-12-13`));
});

test('compact matterGit lineage shortens repo paths, omits matching workspacePath, and preserves full path in tooltip and details', () => {
  const matterGit = {
    repo: '/Users/dev/peer/Peer-Agent',
    baseBranch: 'PeerAgent/dev/0.1.0',
    baseSha: sha,
    taskBranch: 'PeerAgent/task/compact-lineage',
    isolation: 'worktree',
  };
  const row = renderToStaticMarkup(TaskBranchLineage({ matterGit, workspacePath: '/Users/dev/peer', i18n, onOpen() {} }));
  assert.match(row, /class="task-branch-lineage-repo">Peer-Agent<\/bdi>/);
  assert.match(row, /class="task-branch-lineage-sep"[^>]*>·<\/span>/);
  assert.match(row, /PeerAgent\/dev\/0\.1\.0@15f4a144.*data-icon="arrowRight".*PeerAgent\/task\/compact-lineage/);
  assert.match(row, /class="task-branch-lineage-isolation" data-separated="true">worktree<\/span>/);
  assert.match(row, /title="\/Users\/dev\/peer\/Peer-Agent · PeerAgent\/dev\/0\.1\.0@15f4a144 → PeerAgent\/task\/compact-lineage · worktree"/);

  const sameWorkspace = renderToStaticMarkup(TaskBranchLineage({ matterGit, workspacePath: '/Users/dev/peer/Peer-Agent', i18n, onOpen() {} }));
  assert.doesNotMatch(sameWorkspace, /task-branch-lineage-repo/);
  assert.match(sameWorkspace, /title="\/Users\/dev\/peer\/Peer-Agent · /);

  const shared = renderToStaticMarkup(TaskBranchLineage({
    matterGit: { ...matterGit, isolation: 'main_workspace' },
    workspacePath: '/Users/dev/peer',
    i18n,
    onOpen() {},
  }));
  assert.match(shared, />主工作区<\/span>/);

  const scope = renderToStaticMarkup(TaskBranchLineageDetails({ matterGit, i18n }));
  assert.match(scope, /目标仓库.*\/Users\/dev\/peer\/Peer-Agent/);
  assert.match(scope, new RegExp(`title="${sha}"`));
  assert.match(scope, /开发分支.*PeerAgent\/task\/compact-lineage/);
});
