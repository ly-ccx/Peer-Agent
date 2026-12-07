import assert from 'node:assert/strict';
import test from 'node:test';
import { chipMessage, effectiveBase, projectManagedWorktrees, shortBaseName, visibleBaselines } from './worktreeBaseline.ts';

const candidates = [
  { name: 'old-local', kind: 'local' as const, committerDate: 90 },
  { name: 'origin/topic', kind: 'remote' as const, committerDate: 10 },
  { name: 'origin/PeerAgent/rc-55-train', kind: 'remote' as const, committerDate: 20 },
  { name: 'origin/PeerAgent/dev/0.1.0', kind: 'remote' as const, committerDate: 30 },
  { name: 'origin/main', kind: 'remote' as const, committerDate: 5 },
];

test('baseline picker prefers the remote default, dev lines, and release trains', () => {
  assert.deepEqual(visibleBaselines(candidates, '', 'origin/main', 'origin/PeerAgent/dev/0.1.0').map(row => row.name), [
    'origin/main',
    'origin/PeerAgent/dev/0.1.0',
    'origin/PeerAgent/rc-55-train',
    'origin/topic',
  ]);
  assert.deepEqual(visibleBaselines(candidates, 'old', 'origin/main', '').map(row => row.name), ['old-local']);
  assert.deepEqual(visibleBaselines(candidates, '', 'origin/main', 'old-local').map(row => row.name).at(-1), 'old-local');
});

test('managed worktrees exclude the main checkout and finished cleanups', () => {
  const rows = projectManagedWorktrees([
    { sessionId: 'main', status: 'running', deliveryBinding: { executionIsolation: 'worktree', worktreePath: '/repo', repoRoot: '/repo', taskBranch: 'main', repoKey: '.' } },
    { sessionId: 'done', status: 'running', deliveryBinding: { effectiveIsolation: 'worktree', worktreePath: '/wt/done', repoRoot: '/repo', taskBranch: 'task/done', worktreeCleanup: { status: 'cleaned' } } },
    { sessionId: 'wait', status: 'result_ready', report: { changedFiles: [] }, deliveryBinding: { effectiveIsolation: 'worktree', worktreePath: '/wt/wait', repoRoot: '/repo', taskBranch: 'task/wait', baseRef: 'origin/main', repoKey: '.' } },
    { sessionId: 'live', status: 'running', report: { changedFiles: [{ path: 'a' }, { path: 'b' }] }, deliveryBinding: { effectiveIsolation: 'worktree', worktreePath: '/wt/live', repoRoot: '/repo', taskBranch: 'feat/live', baseRef: 'origin/PeerAgent/dev/0.1.0', repoKey: '.' } },
    { sessionId: 'closed', status: 'accepted', deliveryBinding: { effectiveIsolation: 'worktree', worktreePath: '/wt/old', repoRoot: '/repo', taskBranch: 'task/old' } },
  ], { '.': 'Peer-Agent' });
  assert.deepEqual(rows.map(row => [row.sessionId, row.live, row.changedCount, row.repoName]), [
    ['live', true, 2, 'Peer-Agent'],
    ['wait', false, 0, 'Peer-Agent'],
  ]);
});

test('the composer chip names active worktrees, otherwise repos or the short baseline', () => {
  assert.equal(shortBaseName('origin/PeerAgent/dev/0.1.0'), 'PeerAgent/dev/0.1.0');
  assert.deepEqual(chipMessage(2, 3, 'main'), { key: 'projectAgent.git.worktrees', count: 2, live: true, plain: '' });
  assert.deepEqual(chipMessage(0, 2, 'main'), { key: 'projectAgent.git.repoChip', count: 2, live: false, plain: '' });
  assert.equal(chipMessage(0, 1, 'PeerAgent/dev/0.1.0').plain, 'PeerAgent/dev/0.1.0');
  assert.equal(effectiveBase({ repoKey: '.', defaultRef: 'origin/main' }, { '.': 'origin/PeerAgent/dev/0.1.0' }), 'origin/PeerAgent/dev/0.1.0');
  assert.equal(effectiveBase({ repoKey: '.', defaultRef: 'origin/main' }, {}), 'origin/main');
});
