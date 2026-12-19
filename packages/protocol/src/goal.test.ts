import assert from 'node:assert/strict';
import test from 'node:test';

import {
  formatGoalDeliveryHandoff,
  formatGoalDeliveryHandoffLamp,
  formatGoalDeliveryRoute,
  isQualityReviewBlockingMerge,
  type GoalDeliveryBinding,
  type GoalPlan,
} from './goal.ts';

function planWithDelivery(overrides: Partial<GoalPlan> = {}): GoalPlan {
  return {
    planId: 'plan-delivery',
    title: '实现 Task 隔离交付',
    goal: '从知识仓发起，改代码仓',
    status: 'accepted',
    workflowKind: 'goal_self_driven',
    originWorkspacePath: '/repo/peer-knowledge',
    targetWorkspacePath: '/repo/peer_agent',
    tasks: [],
    createdAt: '2026-08-13T00:00:00.000Z',
    updatedAt: '2026-08-13T00:00:00.000Z',
    ...overrides,
  } as GoalPlan;
}

test('GoalPlanStatus 联合类型包含 interrupted 挂起态且不挤占 failed 语义', () => {
  // ADR 73：未消费执行中断是独立可恢复挂起态，不是失败终态。
  const interruptedPlan = planWithDelivery({ status: 'interrupted' });
  assert.equal(interruptedPlan.status, 'interrupted');
  assert.notEqual(interruptedPlan.status, 'failed');
});

test('GoalPlan 用 targetBranch 表达交付分支，不把 workspace 路径当唯一路由', () => {
  const plan = planWithDelivery({
    targetRepoId: 'peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
  });
  assert.equal(plan.targetBranch, 'PeerAgent/0.0.4');
  assert.notEqual(plan.targetBranch, 'main');
  assert.equal(plan.originWorkspacePath, '/repo/peer-knowledge');
  assert.equal(plan.targetWorkspacePath, '/repo/peer_agent');
  assert.equal(plan.targetRepoId, 'peer_agent');
});

test('缺目标分支时 GoalPlan 保持未绑定，不能假装已经指向 main', () => {
  const plan = planWithDelivery();
  assert.equal(plan.targetBranch, undefined);
  assert.equal(plan.targetBranchSource, undefined);
  assert.equal(plan.deliveryBinding, undefined);
});

test('有代码副作用时 deliveryBinding 必须带确认来源，并允许标明未隔离执行', () => {
  const binding: GoalDeliveryBinding = {
    repoId: 'peer_agent',
    targetWorkspacePath: '/repo/peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    baseCommit: '6d98092',
    targetBranchSource: 'user_confirmed',
    executionIsolation: 'none',
    boundAt: '2026-08-13T06:40:00.000Z',
  };
  const plan = planWithDelivery({
    targetRepoId: binding.repoId,
    targetBranch: binding.targetBranch,
    baseCommit: binding.baseCommit,
    targetBranchSource: binding.targetBranchSource,
    deliveryBinding: binding,
  });
  assert.equal(plan.deliveryBinding?.targetBranch, 'PeerAgent/0.0.4');
  assert.equal(plan.deliveryBinding?.targetBranchSource, 'user_confirmed');
  assert.equal(plan.deliveryBinding?.executionIsolation, 'none');
  assert.notEqual(plan.deliveryBinding?.targetBranch, 'main');
});

test('deliveryBinding 能记下任务分支和 Worktree 路径，并把隔离标成 worktree', () => {
  const binding: GoalDeliveryBinding = {
    repoId: 'peer_agent',
    targetWorkspacePath: '/repo/peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
    executionIsolation: 'worktree',
    taskBranch: 'peer-goal/plan-delivery',
    worktreePath: '/tmp/peer-goal-worktrees/plan-delivery',
    boundAt: '2026-08-13T08:40:00.000Z',
  };
  const plan = planWithDelivery({
    targetRepoId: binding.repoId,
    targetBranch: binding.targetBranch,
    targetBranchSource: binding.targetBranchSource,
    deliveryBinding: binding,
  });
  assert.equal(plan.deliveryBinding?.taskBranch, 'peer-goal/plan-delivery');
  assert.equal(plan.deliveryBinding?.worktreePath, '/tmp/peer-goal-worktrees/plan-delivery');
  assert.equal(plan.deliveryBinding?.executionIsolation, 'worktree');
  assert.equal(
    formatGoalDeliveryRoute(plan),
    '来源 peer-knowledge · 交付 peer_agent · peer-goal/plan-delivery · from PeerAgent/0.0.4 · 独立执行环境',
  );
});

test('formatGoalDeliveryRoute 有任务子分支时写成 feat · from 源头', () => {
  assert.equal(
    formatGoalDeliveryRoute({
      targetRepoId: 'peer_agent',
      targetBranch: 'develop',
      deliveryBinding: {
        repoId: 'peer_agent',
        targetWorkspacePath: '/repo/peer_agent',
        targetBranch: 'develop',
        targetBranchSource: 'preconfigured',
        executionIsolation: 'none',
        taskBranch: 'PeerAgent/验收合入',
        boundAt: '2026-08-22T06:00:00.000Z',
      },
    }),
    '交付 peer_agent · PeerAgent/验收合入 · from develop · 未隔离执行',
  );
});

test('formatGoalDeliveryRoute 展示来源仓、交付仓和目标分支，不补 main', () => {
  assert.equal(
    formatGoalDeliveryRoute({
      originWorkspacePath: '/repo/peer-knowledge',
      targetWorkspacePath: '/repo/peer_agent',
      targetRepoId: 'peer_agent',
      targetBranch: 'PeerAgent/0.0.4',
    }),
    '来源 peer-knowledge · 交付 peer_agent · PeerAgent/0.0.4',
  );
  assert.equal(
    formatGoalDeliveryRoute({
      originWorkspacePath: '/repo/peer-knowledge',
      targetWorkspacePath: '/repo/peer_agent',
    }),
    '来源 peer-knowledge · 交付 peer_agent · 目标分支未确认',
  );
  assert.equal(
    formatGoalDeliveryRoute({
      originWorkspacePath: '/repo/peer_agent',
      targetWorkspacePath: '/repo/peer_agent',
    })?.includes('main'),
    false,
  );
});

test('formatGoalDeliveryHandoff 有交付线即可展示合回状态，不必先验收', () => {
  const binding: GoalDeliveryBinding = {
    repoId: 'peer_agent',
    targetWorkspacePath: '/repo/peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
    executionIsolation: 'worktree',
    taskBranch: 'peer-goal/plan-delivery',
    worktreePath: '/tmp/peer-goal-worktrees/plan-delivery',
    boundAt: '2026-08-13T08:40:00.000Z',
  };
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'delivered',
        repoId: 'peer_agent',
        targetBranch: 'PeerAgent/0.0.4',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    '已合进 peer_agent / PeerAgent/0.0.4',
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'delivering',
        repoId: 'peer_agent',
        targetBranch: 'PeerAgent/0.0.4',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    '正在合回至PeerAgent/0.0.4',
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'stopped',
        stoppedReason: 'quality_review_pending',
        targetBranch: 'PeerAgent/0.0.4',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    '质量自检还没过线，没法合进发版线。点「继续修」，把缺的检查补上后再合。',
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'stopped',
        stoppedReason: 'missing_task_commits',
        targetBranch: 'PeerAgent/0.0.4',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    '任务线还没有可合入的提交。改动还在工作区里，先提交再合并。',
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'stopped',
        targetBranch: 'PeerAgent/0.0.4',
        stoppedReason: 'target_branch_moved',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    'PeerAgent/0.0.4：目标分支或提交已变化。',
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'stopped',
        targetBranch: 'PeerAgent/0.0.4',
        stoppedReason: 'target_checkout_dirty',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    'PeerAgent/0.0.4：目标工作区有未提交改动或未完成的 Git 操作，尚未开始合并。',
  );
  assert.equal(
    formatGoalDeliveryHandoffLamp({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'stopped',
        targetBranch: 'PeerAgent/0.0.4',
        stoppedReason: 'target_checkout_dirty',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    'PeerAgent/0.0.4：目标工作区有未提交改动或未完成的 Git 操作，尚未开始合并。',
  );
  assert.equal(
    formatGoalDeliveryHandoffLamp({
      status: 'completed',
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'idle',
        targetBranch: 'PeerAgent/0.0.4',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    '尚未合回至PeerAgent/0.0.4',
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: {
        ...binding,
        executionIsolation: 'none',
        taskBranch: undefined,
        worktreePath: undefined,
      },
      deliveryHandoff: {
        status: 'delivered',
        repoId: 'peer_agent',
        targetBranch: 'PeerAgent/0.0.4',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    undefined,
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: {
        ...binding,
        executionIsolation: 'none',
        worktreePath: undefined,
      },
      deliveryHandoff: {
        status: 'delivered',
        repoId: 'peer_agent',
        targetBranch: 'PeerAgent/0.0.4',
        updatedAt: '2026-08-14T01:01:00.000Z',
      },
    }),
    '已合进 peer_agent / PeerAgent/0.0.4',
  );
});

test('ADR 68：direct 交付的灯条与标签用交付语义，不出现「还没进/已合进」', () => {
  const binding: GoalDeliveryBinding = {
    repoId: 'peer_agent',
    targetBranch: '0.0.9',
    targetBranchSource: 'preconfigured',
    executionIsolation: 'none',
    taskBranch: 'PeerAgent/提交右侧拖拽修复',
    boundAt: '2026-08-26T06:31:01.091Z',
  };

  // direct delivered：灯条与标签都用「已随交付」。
  assert.equal(
    formatGoalDeliveryHandoffLamp({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'delivered',
        deliveryMode: 'direct',
        targetBranch: '0.0.9',
        updatedAt: '2026-08-26T07:00:00.000Z',
      },
    }),
    '已随 0.0.9 交付',
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: binding,
      deliveryHandoff: {
        status: 'delivered',
        deliveryMode: 'direct',
        repoId: 'peer_agent',
        targetBranch: '0.0.9',
        updatedAt: '2026-08-26T07:00:00.000Z',
      },
    }),
    '已随 peer_agent / 0.0.9 交付',
  );

  // 非隔离完成、还没有 handoff 记录：不显示「还没进」（完成即交付，无合回语义）。
  assert.equal(
    formatGoalDeliveryHandoffLamp({
      status: 'completed',
      deliveryBinding: binding,
    }),
    undefined,
  );

  // 隔离计划完成、无记录：仍显示「还没进」（确有待合回的工作）。
  assert.equal(
    formatGoalDeliveryHandoffLamp({
      status: 'completed',
      deliveryBinding: { ...binding, executionIsolation: 'worktree' },
    }),
    '尚未合回至0.0.9',
  );

  // merge 模式 delivered（缺省 deliveryMode）：灯条说「已归档到」。
  assert.equal(
    formatGoalDeliveryHandoffLamp({
      deliveryBinding: { ...binding, executionIsolation: 'worktree' },
      deliveryHandoff: {
        status: 'delivered',
        targetBranch: '0.0.9',
        updatedAt: '2026-08-26T07:00:00.000Z',
      },
    }),
    '已归档到0.0.9',
  );
});

test('isQualityReviewBlockingMerge ignores stale quality_review_pending after review passed', () => {
  const binding: GoalDeliveryBinding = {
    repoId: 'peer_agent',
    targetWorkspacePath: '/repo/peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
    executionIsolation: 'worktree',
    taskBranch: 'peer-goal/plan-delivery',
    worktreePath: '/tmp/peer-goal-worktrees/plan-delivery',
    boundAt: '2026-08-13T08:40:00.000Z',
  };
  const pendingHandoff = {
    status: 'stopped' as const,
    targetBranch: 'PeerAgent/0.0.4',
    stoppedReason: 'quality_review_pending',
    updatedAt: '2026-08-14T01:01:00.000Z',
  };
  assert.equal(
    isQualityReviewBlockingMerge({
      deliveryHandoff: pendingHandoff,
    }),
    true,
  );
  assert.equal(
    isQualityReviewBlockingMerge({
      qualityReview: { status: 'passed' },
      deliveryHandoff: pendingHandoff,
    }),
    false,
  );
  assert.equal(
    formatGoalDeliveryHandoff({
      deliveryBinding: binding,
      qualityReview: { status: 'passed' },
      deliveryHandoff: pendingHandoff,
    }),
    undefined,
  );
  assert.equal(
    formatGoalDeliveryHandoffLamp({
      status: 'completed',
      deliveryBinding: binding,
      qualityReview: { status: 'passed' },
      deliveryHandoff: pendingHandoff,
    }),
    '尚未合回至PeerAgent/0.0.4',
  );
});

test('handoff reasons, legacy target fallback and actions agree with native and desktop projection', async () => {
  const { readFileSync } = await import('node:fs');
  const { handoffReason, handoffActions } = await import('./handoff-card.ts');
  const fixtures = JSON.parse(readFileSync(new URL('../test-fixtures/handoff-reasons.json', import.meta.url), 'utf8'));
  for (const [stoppedReason, category, label, action] of fixtures) {
    const deliveryBinding: GoalDeliveryBinding = { executionIsolation: 'worktree', repoId: 'r',
      targetBranch: 'PeerAgent/settings', targetBranchSource: 'workspace_head', boundAt: 't' };
    const deliveryHandoff = { status: 'stopped' as const, stoppedReason, updatedAt: 't' };
    assert.equal(handoffReason(stoppedReason), category);
    assert.equal(handoffActions('stopped', stoppedReason)[0], action);
    for (const format of [formatGoalDeliveryHandoff, formatGoalDeliveryHandoffLamp]) {
      const result = format({ deliveryBinding, deliveryHandoff })!;
      assert.ok(result.includes(label) && result.includes('PeerAgent/settings'), result);
      assert.match(format({ deliveryBinding, deliveryHandoff: { ...deliveryHandoff, targetBranch: 'attempt' } })!, /attempt/);
      const unknown = { deliveryBinding: { ...deliveryBinding, targetBranch: '' }, deliveryHandoff };
      assert.match(format(unknown)!, /未确认目标分支/);
      assert.match(format(unknown, { locale: 'en' })!, /unconfirmed target branch/);
    }
  }
});

test('handoff terminal receipts and stopped reasons never format internal codes', async () => {
  const { handoffActions, handoffReason } = await import('./handoff-card.ts');
  const deliveryBinding: GoalDeliveryBinding = { executionIsolation: 'worktree', repoId: 'r',
    targetBranch: 'settings', targetBranchSource: 'workspace_head', boundAt: 't' };
  assert.equal(handoffReason('lifecycle_hook_denied'), 'securityCheck');
  for (const stoppedReason of ['target_branch_mismatch', 'base_branch_checked_out_dirty', 'base_branch_missing',
    'publish_remote_missing', 'publish_push_failed', 'worktree_has_uncommitted_changes',
    'lifecycle_hook_denied', 'unexpected_code']) {
    for (const locale of ['zh', 'en'] as const) {
      const deliveryHandoff = { status: 'stopped' as const, stoppedReason, updatedAt: 't' };
      assert.doesNotMatch(formatGoalDeliveryHandoff({ deliveryBinding, deliveryHandoff }, { locale })!, /_/);
    }
  }
  assert.match(
    formatGoalDeliveryHandoff({ deliveryBinding, deliveryHandoff: { status: 'stopped', stoppedReason: 'lifecycle_hook_denied', updatedAt: 't' } }, { locale: 'en' })!,
    /Pre-handoff security scan failed/,
  );
  assert.deepEqual(handoffActions('closed_external'), []);
  assert.deepEqual(handoffActions('published_branch'), ['mark_already_landed']);
  assert.deepEqual(handoffActions('already_landed'), ['mark_already_landed']);
  assert.equal(handoffActions('stopped', 'target_branch_mismatch', true).includes('merge_now'), false);
});

test('handoffReason normalizes and maps all backend error codes and preserves conflict priority over branchMismatch', async () => {
  const { handoffReason, handoffActions } = await import('./handoff-card.ts');
  const expected: ReadonlyArray<readonly [string, string]> = [
    ['HANDOFF_TARGET_MISMATCH', 'changed'],
    ['handoff_target_mismatch', 'changed'],
    ['target_tip_changed', 'changed'],
    ['target_branch_changed', 'changed'],
    ['target_branch_moved', 'changed'],
    ['STALE_HANDOFF_CARD', 'stale'],
    ['HANDOFF_ACTION_NOT_ALLOWED', 'stale'],
    ['operation_mismatch', 'stale'],
    ['worktree_already_cleaned', 'stale'],
    ['MATTER_NOT_ACTIVE', 'matterClosed'],
    ['RUN_CLOSED', 'matterClosed'],
    ['HANDOFF_RECONCILIATION_REQUIRED', 'reconciling'],
    ['handoff_reconciliation_required', 'reconciling'],
    ['execution_stop_unconfirmed', 'running'],
    ['worktree_identity_mismatch', 'worktreeMismatch'],
    ['ISOLATION_BLOCKED', 'worktreeMismatch'],
    ['UNSAFE_WORKTREE_PATH', 'worktreeMismatch'],
    ['cleanup_failed', 'cleanupFailed'],
    ['worktree_cleanup_dirty', 'cleanupFailed'],
    ['worktree_cleanup_reconciliation_required', 'cleanupFailed'],
    ['LEASE_REQUIRED', 'leaseRequired'],
    [' MERGE_CONFLICT ', 'conflict'],
  ];
  const deliveryBinding: GoalDeliveryBinding = {
    executionIsolation: 'worktree', repoId: 'r',
    targetBranch: 'PeerAgent/rc-55-train', targetBranchSource: 'workspace_head', boundAt: 't',
  };
  for (const [code, category] of expected) {
    assert.equal(handoffReason(code), category, code);
    for (const locale of ['zh', 'en'] as const) {
      const formatted = formatGoalDeliveryHandoff(
        { deliveryBinding, deliveryHandoff: { status: 'stopped', stoppedReason: code, updatedAt: 't' } },
        { locale },
      )!;
      assert.doesNotMatch(formatted, /_/, `${code} (${locale}): ${formatted}`);
    }
  }
  assert.deepEqual(
    handoffActions('stopped', 'merge_conflict', true),
    ['resolve_conflict_in_task', 'handle_manually', 'discard_changes', 'publish_branch_for_pr', 'mark_already_landed'],
  );
  assert.deepEqual(
    handoffActions('stopped', 'MERGE_CONFLICT', true),
    ['resolve_conflict_in_task', 'handle_manually', 'discard_changes', 'publish_branch_for_pr', 'mark_already_landed'],
  );
});
