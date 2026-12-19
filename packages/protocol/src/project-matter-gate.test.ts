import { test } from 'node:test';
import assert from 'node:assert/strict';
import { worktreeGateReason, WORKTREE_GATE_CODES } from './project-matter.ts';

test('worktree gate codes preserve unknown reasons and require complete legacy evidence', () => {
  const git = { repo: null, baseBranch: null, taskBranch: null, isolation: 'worktree', baseSha: 'abc', headSha: 'abc', clean: true, filesChanged: 0 };
  const legacy = 'invalid_or_dirty_commit';
  for (const code of WORKTREE_GATE_CODES) assert.equal(worktreeGateReason(code), code);
  assert.equal(worktreeGateReason(legacy, git), 'no_code_changes');
  for (const mismatch of [{ clean: false }, { headSha: 'def' }, { filesChanged: 1 }, { baseSha: null }, { filesChanged: undefined }]) {
    assert.equal(worktreeGateReason(legacy, { ...git, ...mismatch }), legacy);
  }
  assert.equal(worktreeGateReason('other', git), undefined);
});
