import assert from 'node:assert/strict';
import test from 'node:test';

import {
  buildGoalThreadRelationIndex,
  capTaskOverviewByBucket,
  collapseEnvBlockedHandoffs,
  createTaskOverviewAggregator,
  currentStepTitleFromItem,
  displayConversationTitle,
  deriveTaskArtifacts,
  expandGoalThreadRelatives,
  extractPlanSteps,
  MAX_TASK_OVERVIEW_ARTIFACTS,
  looksLikeOpaqueId,
  modelLabelFromConversation,
  providerLabelFromConversation,
  resolveConversationModelLabels,
  sortTaskOverview,
  toAutomationSnapshot,
  toGoalPlanSnapshot,
  isGoalPlanInScope,
  isGoalPlanMetaCandidate,
  isGoalThreadContextPlan,
  isPlanResultAccepted,
  RESULT_ACCEPTANCE_REQUIRED_SINCE,
  isAutomationInScope,
  DEFAULT_HOME_LIMIT,
  DEFAULT_RESULT_READY_WITHIN_MS,
  DEFAULT_RESULT_READY_LIMIT,
  DEFAULT_ACTIVE_WITHIN_MS,
  isCompletedPlanGateCandidate,
} from './task-overview-aggregator.mjs';

// ---------------------------------------------------------------------------
// Conversation 讨论态与 GoalPlan 去重
// ---------------------------------------------------------------------------

test('GoalPlan unread state follows the persisted conversation read watermark', () => {
  const conversations = [
    {
      id: 'conversation-1',
      title: '任务会话',
      workspacePath: '/work/peer_agent',
      updatedAt: '2026-08-09T02:00:00.000Z',
      lastReadAt: '2026-08-09T01:00:00.000Z',
    },
  ];
  const marked = [];
  const plan = {
    planId: 'plan-1',
    conversationId: 'conversation-1',
    title: '验证阅读水位',
    status: 'executing',
    updatedAt: '2026-08-09T02:00:00.000Z',
    targetWorkspacePath: '/work/peer_agent',
    runner: { status: 'running' },
  };
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [plan],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => conversations,
    markTaskRead: (conversationId) => marked.push(conversationId),
  });

  assert.equal(agg.listTaskOverview({ activeWithinMs: 0 })[0].isUnread, true);
  assert.deepEqual(
    agg.markTasksRead({ conversationIds: ['conversation-1', 'conversation-1', ''] }),
    { markedCount: 1 },
  );
  assert.deepEqual(marked, ['conversation-1']);

  conversations[0].lastReadAt = '2026-08-09T02:00:00.000Z';
  assert.equal(agg.listTaskOverview({ activeWithinMs: 0 })[0].isUnread, false);
  conversations[0].updatedAt = '2026-08-09T03:00:00.000Z';
  plan.updatedAt = '2026-08-09T03:00:00.000Z';
  assert.equal(agg.listTaskOverview({ activeWithinMs: 0 })[0].isUnread, true);
});

test('aggregator projects conversations without GoalPlans as discussion tasks', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => [] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-1',
        title: '讨论 Task 与 Plan 的界面关系',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-09T01:00:00.000Z',
      },
    ],
  });

  const items = agg.listTaskOverview({ activeWithinMs: 0 });
  assert.equal(items.length, 1);
  assert.equal(items[0].source, 'conversation');
  assert.equal(items[0].title, '讨论 Task 与 Plan 的…');
  assert.equal(items[0].statusLabel, '有未读');
  assert.equal(items[0].actionLabel, '打开');
});

test('aggregator keeps read and unread conversations in discussion history', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => [] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-read',
        title: '已经看过的沟通',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-09T01:00:00.000Z',
        lastReadAt: '2026-08-09T01:30:00.000Z',
      },
      {
        id: 'conversation-unread',
        title: '有新消息未读',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-09T02:00:00.000Z',
        lastReadAt: '2026-08-09T01:00:00.000Z',
      },
    ],
  });

  const items = agg.listTaskOverview({ activeWithinMs: 0 });
  assert.equal(items.length, 2);
  assert.deepEqual(
    items.map((item) => [item.conversationId, item.statusLabel, item.isUnread]),
    [
      ['conversation-unread', '有未读', true],
      ['conversation-read', '已读', false],
    ],
  );
});

test('displayConversationTitle truncates long user text and rejects command-like titles', () => {
  assert.equal(displayConversationTitle('短标题'), '短标题');
  assert.equal(displayConversationTitle('这一段话废话太多了，你看看标题怎么精简一下').endsWith('…'), true);
  assert.equal(displayConversationTitle('> tsc -p tsconfig.build.json src/task-overview.ts'), '未命名沟通');
  assert.equal(displayConversationTitle('好，就这么做'), '未命名沟通');
  assert.equal(displayConversationTitle('认可'), '未命名沟通');
});

test('currentStepTitleFromItem prefers current plan step', () => {
  assert.equal(
    currentStepTitleFromItem({
      planSteps: [
        { taskId: 'a', title: '已完成', status: 'completed' },
        { taskId: 'b', title: '梳理行动权', status: 'running', current: true },
      ],
    }),
    '梳理行动权',
  );
});

test('aggregator keeps one Task per conversation and uses plan.title as main title', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        {
          planId: 'plan-old',
          conversationId: 'conversation-1',
          status: 'completed',
          title: '旧 Goal',
          updatedAt: '2026-08-09T01:30:00.000Z',
          resultAcceptance: { acceptedAt: '2026-08-09T01:45:00.000Z' },
        },
        {
          planId: 'plan-1',
          conversationId: 'conversation-1',
          status: 'executing',
          title: '实现 Task 上下文界面',
          updatedAt: '2026-08-09T02:00:00.000Z',
        },
      ],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-1',
        title: '讨论 Task 与 Plan 的界面关系',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-09T01:00:00.000Z',
      },
    ],
  });

  const items = agg.listTaskOverview({ activeWithinMs: 0 });
  assert.equal(items.length, 1);
  assert.equal(items[0].source, 'goal_plan');
  assert.equal(items[0].conversationId, 'conversation-1');
  // 主标题固定 plan.title；会话原话不得压过任务名。
  assert.equal(items[0].title, '实现 Task 上下文界面');
  // 无 planSteps 时不伪造 currentGoalTitle（不再回填 plan 标题当「当前目标」）。
  assert.equal(items[0].currentGoalTitle, undefined);
});

test('aggregator 不把 completed 当待验收卡；默认工作台为空', () => {
  const plans = [
    {
      planId: 'result-old',
      conversationId: 'conversation-results',
      status: 'completed',
      title: '第一项结果',
      updatedAt: '2026-08-09T01:00:00.000Z',
    },
    {
      planId: 'result-new',
      conversationId: 'conversation-results',
      status: 'completed',
      title: '第二项结果',
      updatedAt: '2026-08-09T02:00:00.000Z',
    },
    {
      planId: 'result-accepted',
      conversationId: 'conversation-results',
      status: 'completed',
      title: '已完成结果',
      updatedAt: '2026-08-09T03:00:00.000Z',
      resultAcceptance: { acceptedAt: '2026-08-09T03:30:00.000Z' },
    },
  ];
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => plans },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-results',
        title: '同一会话中的多项结果',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-09T03:00:00.000Z',
      },
    ],
  });

  const live = agg.listTaskOverview({ activeWithinMs: 0 });
  assert.equal(live.filter((item) => item.actionRight === 'result_ready').length, 0);
  assert.ok(live.every((item) => item.source === 'conversation' || item.actionRight !== 'terminal'));
  const history = agg.listTaskOverview({ includeTerminal: true, activeWithinMs: 0 });
  assert.ok(history.filter((item) => item.source === 'goal_plan').every((item) => item.actionRight === 'terminal'));
});

// ---------------------------------------------------------------------------
// 快照组装
// ---------------------------------------------------------------------------

test('toGoalPlanSnapshot 组装 workspace 标签 / progress / runner.status', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p1',
    status: 'executing',
    runner: { status: 'running' },
    title: '回归验证',
    targetWorkspacePath: '/Users/x/peer_agent',
    progress: { completed: 7, total: 9 },
    updatedAt: '2026-08-07T02:00:00Z',
    conversationId: 'c1',
  });
  assert.equal(snapshot.planId, 'p1');
  assert.equal(snapshot.runnerStatus, 'running');
  assert.equal(snapshot.interrupted, false);
  assert.equal(snapshot.workspaceLabel, 'peer_agent');
  assert.deepEqual(snapshot.progress, { completed: 7, total: 9 });
  assert.equal(snapshot.accepted, false);
});

test('分桶截断：result_ready 洪峰不再挤掉 peer_advancing 与 discussion', () => {
  const mk = (id, actionRight) => ({
    taskId: id,
    actionRight,
    title: `t-${id}`,
    lastActiveAt: '2026-08-14T00:00:00.000Z',
  });
  const flood = Array.from({ length: 500 }, (_, i) => mk(`r${i}`, 'result_ready'));
  const mixed = [
    mk('needs-1', 'needs_you'),
    ...flood,
    mk('adv-1', 'peer_advancing'),
    mk('adv-2', 'peer_advancing'),
    { ...mk('disc-1', 'discussion'), actionRight: 'discussion' },
  ];
  const sorted = mixed; // 排序已由 sortTaskOverview 保证；此处直接验证截断契约
  const capped = capTaskOverviewByBucket(sorted, 200);
  const byBucket = {};
  for (const item of capped) byBucket[item.actionRight] = (byBucket[item.actionRight] ?? 0) + 1;
  // result_ready 不限条（500 全保留）；行动权/讨论桶不被挤掉。
  assert.equal(byBucket.result_ready, 500);
  assert.equal(byBucket.needs_you, 1);
  assert.equal(byBucket.peer_advancing, 2);
  assert.equal(byBucket.discussion, 1);
  // 显式小配额仍然生效。
  const tight = capTaskOverviewByBucket(sorted, 200, 50);
  const tightResult = tight.filter((i) => i.actionRight === 'result_ready').length;
  assert.equal(tightResult, 50);
  assert.ok(tight.some((i) => i.actionRight === 'peer_advancing'));
});

test('目标线：带 parentPlanId 的 plan 投影出 rootPlanId/relationType/depth/round/rootPlanTitle', () => {
  const root = {
    planId: 'plan-root',
    status: 'completed',
    title: '统一工具栏圆角',
    createdAt: '2026-08-13T10:00:00.000Z',
    updatedAt: '2026-08-13T10:30:00.000Z',
    targetWorkspacePath: '/Users/x/peer-knowledge',
  };
  const derived = {
    planId: 'plan-r2',
    parentPlanId: 'plan-root',
    rootPlanId: 'plan-root',
    relationType: 'derived',
    depth: 1,
    status: 'completed',
    title: '截图验收工具栏圆角',
    createdAt: '2026-08-13T11:00:00.000Z',
    updatedAt: '2026-08-13T11:20:00.000Z',
    targetWorkspacePath: '/Users/x/peer-knowledge',
  };
  const relationIndex = buildGoalThreadRelationIndex([root, derived]);
  const snapshot = toGoalPlanSnapshot(derived, { relationIndex });
  assert.equal(snapshot.rootPlanId, 'plan-root');
  assert.equal(snapshot.parentPlanId, 'plan-root');
  assert.equal(snapshot.relationType, 'derived');
  assert.equal(snapshot.depth, 1);
  assert.equal(snapshot.round, 2);
  assert.equal(snapshot.rootPlanTitle, '统一工具栏圆角');
  // 根自身也投影出线归属，轮次为 1。
  const rootSnapshot = toGoalPlanSnapshot(root, { relationIndex });
  assert.equal(rootSnapshot.rootPlanId, 'plan-root');
  assert.equal(rootSnapshot.round, 1);
  assert.equal(rootSnapshot.parentPlanId, undefined);
});

test('目标线：sourceTaskId 兜底链也能解析出关系；旧数据无关系字段则缺键', () => {
  const parent = {
    planId: 'plan-a',
    status: 'completed',
    title: '第一轮目标',
    createdAt: '2026-08-13T09:00:00.000Z',
    updatedAt: '2026-08-13T09:10:00.000Z',
  };
  const child = {
    // 旧链路：store 校验过 sourceTaskId 指向父计划，但没有显式 parentPlanId。
    planId: 'plan-b',
    sourceTaskId: 'plan-a',
    status: 'completed',
    title: '追问派生轮',
    createdAt: '2026-08-13T09:30:00.000Z',
    updatedAt: '2026-08-13T09:40:00.000Z',
  };
  const relationIndex = buildGoalThreadRelationIndex([parent, child]);
  const snapshot = toGoalPlanSnapshot(child, { relationIndex });
  assert.equal(snapshot.rootPlanId, 'plan-a');
  assert.equal(snapshot.parentPlanId, 'plan-a');
  assert.equal(snapshot.relationType, 'derived');
  assert.equal(snapshot.round, 2);
  // 完全无关系事实的旧计划：四类字段全部缺键，UI 降级平铺。
  const legacy = toGoalPlanSnapshot({
    planId: 'plan-legacy',
    status: 'completed',
    title: '历史孤立计划',
    updatedAt: '2026-08-01T00:00:00.000Z',
  }, { relationIndex });
  assert.equal(legacy.rootPlanId, undefined);
  assert.equal(legacy.parentPlanId, undefined);
  assert.equal(legacy.relationType, undefined);
  assert.equal(legacy.round, undefined);
  assert.equal(legacy.rootPlanTitle, undefined);
});

test('目标线：根计划自指 parentPlanId 仍能求出线根并与子计划归组', () => {
  const rootId = 'plan-self-root';
  const root = {
    planId: rootId,
    parentPlanId: rootId,
    sourceTaskId: 'orient',
    status: 'completed',
    title: '开 0.0.5 开发线',
    createdAt: '2026-08-15T04:20:00.000Z',
    updatedAt: '2026-08-15T04:32:00.000Z',
  };
  const child = {
    planId: 'plan-self-child',
    parentPlanId: rootId,
    sourceTaskId: 'commit',
    status: 'completed',
    title: '落地 @ 文件与会话',
    createdAt: '2026-08-15T04:40:00.000Z',
    updatedAt: '2026-08-15T04:58:00.000Z',
  };
  const relationIndex = buildGoalThreadRelationIndex([root, child]);
  assert.equal(relationIndex.rootPlanIdOf(rootId), rootId);
  assert.equal(relationIndex.parentPlanIdOf(rootId), undefined);
  assert.equal(relationIndex.roundOf(rootId), 1);
  assert.equal(relationIndex.rootPlanIdOf(child.planId), rootId);
  assert.equal(relationIndex.parentPlanIdOf(child.planId), rootId);
  assert.equal(relationIndex.roundOf(child.planId), 2);

  const rootSnapshot = toGoalPlanSnapshot(root, { relationIndex });
  const childSnapshot = toGoalPlanSnapshot(child, { relationIndex });
  assert.equal(rootSnapshot.rootPlanId, rootId);
  assert.equal(rootSnapshot.parentPlanId, undefined);
  assert.equal(rootSnapshot.round, 1);
  assert.equal(childSnapshot.rootPlanId, rootId);
  assert.equal(childSnapshot.parentPlanId, rootId);
  assert.equal(childSnapshot.round, 2);
});

test('toGoalPlanSnapshot 只有交付绑定才标出需要质量自检', () => {
  const workspaceOnly = toGoalPlanSnapshot({
    planId: 'p-workspace-only',
    status: 'completed',
    title: '实现跨仓交付',
    targetWorkspacePath: '/Users/x/peer_agent',
  });
  assert.equal(workspaceOnly.requiresQualityReview, undefined);

  const reviewing = toGoalPlanSnapshot({
    planId: 'p-reviewing',
    status: 'completed',
    title: '实现跨仓交付',
    targetWorkspacePath: '/Users/x/peer_agent',
    deliveryBinding: {
      repoId: 'peer_agent',
      targetBranch: 'PeerAgent/0.0.4',
      targetBranchSource: 'workspace_head',
      isolation: 'none',
    },
  });
  assert.equal(reviewing.requiresQualityReview, true);
  assert.equal(reviewing.qualityReviewStatus, undefined);

  const passed = toGoalPlanSnapshot({
    planId: 'p-passed',
    status: 'completed',
    title: '实现跨仓交付',
    targetWorkspacePath: '/Users/x/peer_agent',
    deliveryBinding: {
      repoId: 'peer_agent',
      targetBranch: 'PeerAgent/0.0.4',
      targetBranchSource: 'workspace_head',
      isolation: 'none',
    },
    qualityReview: { status: 'passed', reviewedAt: '2026-08-13T07:00:00.000Z' },
  });
  assert.equal(passed.requiresQualityReview, true);
  assert.equal(passed.qualityReviewStatus, 'passed');
});

test('toGoalPlanSnapshot 带上来源仓、交付仓和目标分支，不补 main', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p-route',
    status: 'executing',
    title: '实现跨仓交付',
    originWorkspacePath: '/Users/x/peer-knowledge',
    targetWorkspacePath: '/Users/x/peer_agent',
    targetRepoId: 'peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
  });
  assert.equal(snapshot.deliveryRoute, '来源 peer-knowledge · 交付 peer_agent · PeerAgent/0.0.4');
  assert.equal(snapshot.deliveryRoute?.includes('main'), false);

  const unbound = toGoalPlanSnapshot({
    planId: 'p-unbound',
    status: 'executing',
    title: '尚未确认目标分支',
    originWorkspacePath: '/Users/x/peer-knowledge',
    targetWorkspacePath: '/Users/x/peer_agent',
  });
  assert.equal(unbound.deliveryRoute, '来源 peer-knowledge · 交付 peer_agent · 目标分支未确认');
});

test('toGoalPlanSnapshot 隔离执行时写独立执行环境，不再写未隔离执行', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p-isolated',
    status: 'executing',
    title: '隔离执行',
    originWorkspacePath: '/Users/x/peer-knowledge',
    targetWorkspacePath: '/Users/x/peer_agent',
    targetRepoId: 'peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
    deliveryBinding: {
      repoId: 'peer_agent',
      targetWorkspacePath: '/Users/x/peer_agent',
      targetBranch: 'PeerAgent/0.0.4',
      targetBranchSource: 'workspace_head',
      executionIsolation: 'worktree',
      taskBranch: 'peer-goal/p-isolated',
      worktreePath: '/tmp/peer-goal-worktrees/p-isolated',
      boundAt: '2026-08-13T08:40:00.000Z',
    },
  });
  assert.equal(
    snapshot.deliveryRoute,
    '来源 peer-knowledge · 交付 peer_agent · peer-goal/p-isolated · from PeerAgent/0.0.4 · 独立执行环境',
  );
  assert.equal(snapshot.deliveryRoute?.includes('未隔离执行'), false);
});

test('toGoalPlanSnapshot 有交付线即可展示合回状态，不必先验收', () => {
  const isolatedBinding = {
    repoId: 'peer_agent',
    targetWorkspacePath: '/Users/x/peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
    executionIsolation: 'worktree',
    taskBranch: 'peer-goal/p-delivered',
    worktreePath: '/tmp/peer-goal-worktrees/p-delivered',
    boundAt: '2026-08-13T08:40:00.000Z',
  };
  const delivered = toGoalPlanSnapshot({
    planId: 'p-delivered',
    status: 'completed',
    title: '已合进源头',
    originWorkspacePath: '/Users/x/peer-knowledge',
    targetWorkspacePath: '/Users/x/peer_agent',
    targetRepoId: 'peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
    deliveryBinding: isolatedBinding,
    deliveryHandoff: {
      status: 'delivered',
      repoId: 'peer_agent',
      targetBranch: 'PeerAgent/0.0.4',
      updatedAt: '2026-08-14T01:01:00.000Z',
    },
  });
  assert.equal(delivered.deliveryHandoffLabel, '已合进 peer_agent / PeerAgent/0.0.4');

  const stopped = toGoalPlanSnapshot({
    planId: 'p-stopped',
    status: 'completed',
    title: '合回已暂停',
    originWorkspacePath: '/Users/x/peer-knowledge',
    targetWorkspacePath: '/Users/x/peer_agent',
    targetRepoId: 'peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
    deliveryBinding: isolatedBinding,
    deliveryHandoff: {
      status: 'stopped',
      stoppedReason: 'same_target_busy',
      updatedAt: '2026-08-14T01:01:00.000Z',
    },
  });
  assert.equal(stopped.deliveryHandoffLabel, 'PeerAgent/0.0.4：目标分支正在合并。');

  const hidden = toGoalPlanSnapshot({
    planId: 'p-hidden',
    status: 'completed',
    title: '没交付线不显示',
    originWorkspacePath: '/Users/x/peer-knowledge',
    targetWorkspacePath: '/Users/x/peer_agent',
    targetRepoId: 'peer_agent',
    targetBranch: 'PeerAgent/0.0.4',
    targetBranchSource: 'workspace_head',
    deliveryHandoff: {
      status: 'delivered',
      repoId: 'peer_agent',
      targetBranch: 'PeerAgent/0.0.4',
      updatedAt: '2026-08-14T01:01:00.000Z',
    },
  });
  assert.equal(hidden.deliveryHandoffLabel, undefined);
});


test('aggregator projects a live conversation over a stale blocked runner as peer_advancing', () => {
  const plan = {
    planId: 'plan-live-blocked',
    conversationId: 'conversation-live',
    title: '补齐漏迁接口',
    status: 'executing',
    updatedAt: '2026-08-09T02:00:00.000Z',
    targetWorkspacePath: '/work/peer_agent',
    runner: { status: 'blocked', blockedReason: 'permission_required' },
    progress: { completed: 4, total: 6 },
  };
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => [plan] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-live',
        title: '补齐漏迁接口',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-09T02:00:00.000Z',
      },
    ],
    listActiveStreams: () => [{ conversationId: 'conversation-live', streamId: 's1' }],
  });
  const item = agg.listTaskOverview({ activeWithinMs: 0 })[0];
  assert.equal(item.actionRight, 'peer_advancing');
  assert.equal(item.needsYouReason, undefined);
  assert.equal(item.statusLabel, 'Peer 正在推进');
});

test('aggregator keeps waiting_user as a question even when the conversation is live', () => {
  const plan = {
    planId: 'plan-live-question',
    conversationId: 'conversation-live',
    title: '等你选',
    status: 'executing',
    updatedAt: '2026-08-09T02:00:00.000Z',
    targetWorkspacePath: '/work/peer_agent',
    runner: { status: 'waiting_user', blockedReason: 'requested_user_input' },
  };
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => [plan] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-live',
        title: '等你选',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-09T02:00:00.000Z',
      },
    ],
    listActiveStreams: () => [{ conversationId: 'conversation-live', streamId: 's1' }],
  });
  const item = agg.listTaskOverview({ activeWithinMs: 0 })[0];
  assert.equal(item.actionRight, 'needs_you');
  assert.equal(item.needsYouReason, 'user_input');
  assert.equal(item.nextAction, 'answer_question');
});

test('aggregator 把 completed + 预算耗尽的委派计划投影成人类决策，而不是已完成', () => {
  // 桌面表面同一真实反例：plan.status=completed、delegated=true、
  // runner.status=budget_exhausted、无活体流（executionOwnership=unknown）。
  // 修复前 item 是 status=waiting_user + statusLabel=已完成 + actionRight=terminal，
  // 任务卡会出现「已完成」+ 需要你决定的矛盾组合。
  const plan = {
    planId: 'plan-completed-budget',
    conversationId: 'conversation-completed-budget',
    title: '预算耗尽但计划已落完成',
    status: 'completed',
    updatedAt: '2026-08-09T02:00:00.000Z',
    targetWorkspacePath: '/work/peer_agent',
    runner: { status: 'budget_exhausted' },
  };
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => [plan] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-completed-budget',
        title: '预算耗尽但计划已落完成',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-09T02:00:00.000Z',
        // 已读水位晚于更新：确保断言的是生命周期文案，而不是「有未读」。
        lastReadAt: '2026-08-09T03:00:00.000Z',
      },
    ],
    listActiveStreams: () => [],
  });
  const item = agg
    .listTaskOverview({ activeWithinMs: 0 })
    .find((entry) => entry.source === 'goal_plan');
  assert.ok(item, '列表里必须有这条 GoalPlan 卡片');
  // 行动权/下一步/按钮同源：预算门必须给出可决策入口，而不是终态。
  // （statusLabel 会被「已读/未读」水位覆盖，属于另一条展示轴，这里不做断言。）
  assert.equal(item.actionRight, 'needs_you');
  assert.equal(item.needsYouReason, 'decision');
  assert.equal(item.nextAction, 'decide_blocked');
  assert.equal(item.cancelable, true);
  assert.notEqual(item.statusLabel, '已完成');
  assert.notEqual(item.actionRight, 'terminal');
});

test('toGoalPlanSnapshot classifies renderer unavailability as a system-owned blocker', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p-system-blocked',
    status: 'executing',
    runner: {
      status: 'blocked',
      blockedReason: 'No renderer window is available for Goal Runner',
    },
    title: '等待前台接管',
  });
  assert.equal(snapshot.runnerStatus, 'blocked');
  assert.equal(snapshot.systemBlocked, true);
});

test('toGoalPlanSnapshot keeps an auto-recovering runner active instead of projecting a manual interruption', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p-recovering',
    status: 'executing',
    runner: {
      status: 'running',
      phase: 'repair',
      interruption: {
        source: 'stream_error',
        reason: 'socket disconnected',
        interruptedAt: '2026-08-11T00:00:00.000Z',
        recoverable: true,
        attempt: 1,
      },
    },
    title: '恢复网络中断',
    updatedAt: '2026-08-11T00:00:01.000Z',
  });
  assert.equal(snapshot.interrupted, false);
  assert.equal(snapshot.runnerStatus, 'running');
});

test('toGoalPlanSnapshot 透传未消费的 runner interruption', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p-interrupted',
    status: 'failed',
    runner: {
      status: 'failed',
      interruption: {
        source: 'stream_error',
        reason: 'socket disconnected',
        interruptedAt: '2026-08-11T00:00:00.000Z',
      },
    },
    title: '中断任务',
  });
  assert.equal(snapshot.interrupted, true);
  assert.equal(snapshot.interruptionReason, 'socket disconnected');
});

test('aggregator keeps interrupted Goal as one paused item instead of discussion', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [{
        planId: 'p-interrupted',
        conversationId: 'conversation-interrupted',
        status: 'executing',
        runner: {
          status: 'failed',
          interruption: {
            source: 'stream_error',
            reason: 'socket disconnected',
            interruptedAt: '2026-08-11T00:00:00.000Z',
            recoverable: true,
          },
        },
        title: '修复执行中断归类',
        updatedAt: '2026-08-11T00:00:01.000Z',
      }],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [{
      id: 'conversation-interrupted',
      title: '你还是没有解决中断的问题',
      workspacePath: '/work/peer_agent',
      updatedAt: '2026-08-11T00:00:02.000Z',
    }],
  });

  const items = agg.listTaskOverview({ activeWithinMs: 0 });
  assert.equal(items.length, 1);
  assert.equal(items[0].source, 'goal_plan');
  assert.equal(items[0].actionRight, 'paused');
  assert.equal(items[0].nextAction, 'resume');
  assert.equal(items[0].issueDetail, 'socket disconnected');
});

test('toGoalPlanSnapshot 透传 timing，并从会话解析 modelLabel / providerLabel', () => {
  const timing = {
    startedAt: '2026-08-10T00:00:00.000Z',
    activeAccumulatedMs: 12_000,
    activeSegmentStartedAt: '2026-08-10T00:00:30.000Z',
  };
  const snapshot = toGoalPlanSnapshot(
    {
      planId: 'p-timing',
      status: 'executing',
      title: '时长模型',
      timing,
      conversationId: 'c-model',
    },
    { conversation: { model: 'grok-4.5', modelProviderId: 'xai::grok-4.5' } },
  );
  assert.deepEqual(snapshot.timing, timing);
  assert.equal(snapshot.modelLabel, 'grok-4.5');
  assert.equal(snapshot.providerLabel, 'xai');
});

test('looksLikeOpaqueId 识别 UUID 配置 id', () => {
  assert.equal(looksLikeOpaqueId('f5ab0732-a158-4b60-919f-0e319147e183'), true);
  assert.equal(looksLikeOpaqueId('xai'), false);
  assert.equal(looksLikeOpaqueId('grok-4.5'), false);
});

test('modelLabelFromConversation 优先 model，回退 modelProviderId 末段；UUID 不展示', () => {
  assert.equal(modelLabelFromConversation({ model: 'gpt-5.6' }), 'gpt-5.6');
  assert.equal(modelLabelFromConversation({ modelProviderId: 'openai::gpt-5.6' }), 'gpt-5.6');
  assert.equal(modelLabelFromConversation({ modelProviderId: 'local/llama3' }), 'llama3');
  assert.equal(
    modelLabelFromConversation({ modelProviderId: 'f5ab0732-a158-4b60-919f-0e319147e183' }),
    undefined,
  );
  assert.equal(modelLabelFromConversation({}), undefined);
  assert.equal(modelLabelFromConversation(null), undefined);
});

test('providerLabelFromConversation 取可读 group 段；UUID 不展示', () => {
  assert.equal(providerLabelFromConversation({ modelProviderId: 'xai::grok-4.5' }), 'xai');
  assert.equal(providerLabelFromConversation({ modelProviderId: 'openai/gpt-5.6' }), 'openai');
  assert.equal(providerLabelFromConversation({ modelProviderId: 'anthropic' }), 'anthropic');
  assert.equal(
    providerLabelFromConversation({ modelProviderId: 'f5ab0732-a158-4b60-919f-0e319147e183' }),
    undefined,
  );
  assert.equal(providerLabelFromConversation({ model: 'grok-4.5' }), undefined);
  assert.equal(providerLabelFromConversation({}), undefined);
  assert.equal(providerLabelFromConversation(null), undefined);
});

test('resolveConversationModelLabels 通过 listProviders 目录把 UUID 解析成可读标签', () => {
  const providers = [
    {
      id: 'f5ab0732-a158-4b60-919f-0e319147e183',
      groupId: 'xai',
      name: 'xAI',
      model: 'grok-4.5',
      provider: 'xai',
    },
  ];
  const labels = resolveConversationModelLabels(
    {
      modelProviderId: 'f5ab0732-a158-4b60-919f-0e319147e183',
      model: 'f5ab0732-a158-4b60-919f-0e319147e183',
    },
    providers,
  );
  assert.equal(labels.providerLabel, 'xAI');
  assert.equal(labels.modelLabel, 'grok-4.5');
});

test('listTaskOverview 投影 durationMs / modelLabel / providerLabel（目录解析 UUID）', () => {
  const nowMs = Date.now();
  const startedAt = new Date(nowMs - 45_000).toISOString();
  const segmentStart = new Date(nowMs - 15_000).toISOString();
  const providerId = 'f5ab0732-a158-4b60-919f-0e319147e183';
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        {
          planId: 'p-live',
          status: 'executing',
          title: '推进中任务',
          updatedAt: new Date(nowMs).toISOString(),
          targetWorkspacePath: '/x/peer_agent',
          conversationId: 'c-live',
          timing: {
            startedAt,
            activeAccumulatedMs: 30_000,
            activeSegmentStartedAt: segmentStart,
          },
          runner: { status: 'running' },
        },
      ],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'c-live',
        title: '绑定会话',
        workspacePath: '/x/peer_agent',
        updatedAt: new Date(nowMs).toISOString(),
        modelProviderId: providerId,
      },
    ],
    listProviders: () => [
      {
        id: providerId,
        groupId: 'xai',
        name: 'xAI',
        model: 'grok-4.5',
        provider: 'xai',
      },
    ],
  });
  const items = agg.listTaskOverview({ workspacePath: '/x/peer_agent', activeWithinMs: 0 });
  assert.equal(items.length, 1);
  assert.equal(items[0].taskId, 'p-live');
  assert.equal(items[0].modelLabel, 'grok-4.5');
  assert.equal(items[0].providerLabel, 'xAI');
  assert.notEqual(items[0].providerLabel, providerId);
  assert.ok(typeof items[0].durationMs === 'number');
  // 30s 累计 + ~15s open segment ≈ 45s，允许秒级误差
  assert.ok(items[0].durationMs >= 40_000 && items[0].durationMs <= 55_000);
});

test('listTaskOverview 无目录时不把 modelProviderId UUID 投影到卡片', () => {
  const nowMs = Date.now();
  const providerId = 'f5ab0732-a158-4b60-919f-0e319147e183';
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        {
          planId: 'p-uuid',
          status: 'executing',
          title: '无目录任务',
          updatedAt: new Date(nowMs).toISOString(),
          targetWorkspacePath: '/x/peer_agent',
          conversationId: 'c-uuid',
          runner: { status: 'running' },
        },
      ],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'c-uuid',
        title: '绑定会话',
        workspacePath: '/x/peer_agent',
        updatedAt: new Date(nowMs).toISOString(),
        modelProviderId: providerId,
      },
    ],
  });
  const items = agg.listTaskOverview({ workspacePath: '/x/peer_agent', activeWithinMs: 0 });
  assert.equal(items.length, 1);
  assert.equal(items[0].providerLabel, undefined);
  assert.equal(items[0].modelLabel, undefined);
});

test('toGoalPlanSnapshot 缺 planId/status 返回 null', () => {
  assert.equal(toGoalPlanSnapshot({ status: 'executing' }), null);
  assert.equal(toGoalPlanSnapshot({ planId: 'p1' }), null);
  assert.equal(toGoalPlanSnapshot(null), null);
});

test('extractPlanSteps 抽取叶子步骤并标记 current', () => {
  const steps = extractPlanSteps({
    runner: { currentTaskId: 'leaf-2' },
    tasks: [
      {
        taskId: 'group',
        title: '分组',
        status: 'running',
        subtasks: [
          { taskId: 'leaf-1', title: '扩展契约', status: 'completed' },
          { taskId: 'leaf-2', title: '渲染步骤', status: 'running' },
        ],
      },
      { taskId: 'leaf-3', title: '补齐单测', status: 'pending' },
    ],
  });
  assert.deepEqual(steps, [
    { taskId: 'leaf-1', title: '扩展契约', status: 'completed' },
    { taskId: 'leaf-2', title: '渲染步骤', status: 'running', current: true },
    { taskId: 'leaf-3', title: '补齐单测', status: 'pending' },
  ]);
});

test('extractPlanSteps 仅把各叶子任务自己的 Evidence 派生产物挂到对应步骤', () => {
  const steps = extractPlanSteps(
    {
      tasks: [
        { taskId: 'code', title: '代码实现', status: 'completed', evidenceRefs: ['ev-code'] },
        { taskId: 'shot', title: '界面截图', status: 'completed', evidenceRefs: ['ev-shot'] },
        { taskId: 'none', title: '无产物', status: 'pending' },
      ],
    },
    [
      {
        evidenceRef: 'ev-code',
        artifactRefs: ['local-shell-artifact://shell-code/stdout'],
        userArtifacts: [{
          kind: 'code-change',
          ref: 'file:///work/src/app.ts',
          label: '代码变更',
          preview: { kind: 'code', additions: 1, deletions: 1, diffLines: ['--- a/app.ts', '+++ b/app.ts', '-old', '+new'] },
        }],
      },
      {
        evidenceRef: 'ev-shot',
        artifactRefs: ['local-browser-artifact://shot-1/metadata'],
        userArtifacts: [{
          kind: 'image',
          ref: 'local-browser-artifact://shot-1/screenshot',
          label: '界面截图',
          preview: { kind: 'image', dataUrl: 'data:image/png;base64,dGh1bWI=', width: 640, height: 480 },
        }],
      },
    ],
  );
  assert.deepEqual(steps?.[0].artifacts, [
    {
      ref: 'file:///work/src/app.ts',
      kind: 'code',
      label: '代码变更',
      actionLabel: '查看变更',
      preview: { kind: 'code', additions: 1, deletions: 1, diffLines: ['--- a/app.ts', '+++ b/app.ts', '-old', '+new'] },
    },
  ]);
  assert.deepEqual(steps?.[1].artifacts, [
    {
      ref: 'local-browser-artifact://shot-1/screenshot',
      kind: 'image',
      label: '界面截图',
      actionLabel: '预览截图',
      preview: { kind: 'image', dataUrl: 'data:image/png;base64,dGh1bWI=', width: 640, height: 480 },
    },
  ]);
  assert.equal(steps?.[2].artifacts, undefined);
  assert.equal(steps?.[0].artifacts?.some((artifact) => artifact.ref.includes('shot-1')), false);
  assert.doesNotMatch(JSON.stringify(steps?.[0].artifacts), /"label":"(?:shell_|stdout|tool-result)/);
});

test('deriveTaskArtifacts 把存量通用文案回退成真实文件名', () => {
  const artifacts = deriveTaskArtifacts(
    ['ev-legacy-code', 'ev-legacy-file'],
    [
      {
        evidenceRef: 'ev-legacy-code',
        userArtifacts: [{
          kind: 'code-change',
          ref: 'file:///work/src/GoalPlanPanel.tsx',
          path: '/work/src/GoalPlanPanel.tsx',
          label: '代码变更',
          preview: { kind: 'code', additions: 14, deletions: 2, diffLines: ['+new'] },
        }],
      },
      {
        evidenceRef: 'ev-legacy-file',
        userArtifacts: [{
          kind: 'file',
          ref: 'file:///work/src/goalPlanTree.ts',
          path: '/work/src/goalPlanTree.ts',
          label: '新建文件',
          preview: { kind: 'code', additions: 8, deletions: 0, diffLines: ['+ 新建文件，共 8 行'] },
        }],
      },
    ],
  );

  assert.deepEqual(artifacts.map((artifact) => artifact.label), ['GoalPlanPanel.tsx', 'goalPlanTree.ts']);
  assert.deepEqual(
    artifacts.map((artifact) => [artifact.preview?.additions, artifact.preview?.deletions]),
    [[14, 2], [8, 0]],
  );
});

test('deriveTaskArtifacts 缺 label 时退回真实文件名，并保留新建文件的增删统计', () => {
  const artifacts = deriveTaskArtifacts(
    ['ev-new-file', 'ev-edit'],
    [
      {
        evidenceRef: 'ev-new-file',
        // 新建文件：kind='file' 也带 code 预览，不能在归一化时被丢掉。
        userArtifacts: [{
          kind: 'file',
          ref: 'file:///work/src/created.ts',
          path: '/work/src/created.ts',
          preview: { kind: 'code', additions: 12, deletions: 0, diffLines: ['+ 新建文件，共 12 行'] },
        }],
      },
      {
        evidenceRef: 'ev-edit',
        userArtifacts: [{
          kind: 'code-change',
          ref: 'file:///work/src/changed.ts',
          path: '/work/src/changed.ts',
          preview: { kind: 'code', additions: 3, deletions: 2, diffLines: ['-old', '+new'] },
        }],
      },
    ],
  );

  // label 必须是可区分的文件名，而不是「新建文件」「代码变更」这类固定文案。
  assert.deepEqual(artifacts.map((artifact) => artifact.label), ['created.ts', 'changed.ts']);
  assert.deepEqual(
    artifacts.map((artifact) => [artifact.preview?.additions, artifact.preview?.deletions]),
    [[12, 0], [3, 2]],
  );
});

test('deriveTaskArtifacts 丢弃错配或越界的 hover preview，但保留用户产物', () => {
  const artifacts = deriveTaskArtifacts(
    ['bad-code', 'bad-image'],
    [
      {
        evidenceRef: 'bad-code',
        userArtifacts: [{
          kind: 'code-change',
          ref: 'file:///work/src/bad.ts',
          preview: { kind: 'image', dataUrl: 'data:image/png;base64,eA==', width: 1, height: 1 },
        }],
      },
      {
        evidenceRef: 'bad-image',
        userArtifacts: [{
          kind: 'image',
          ref: 'local-browser-artifact://bad/screenshot',
          preview: { kind: 'image', dataUrl: 'file:///tmp/secret.png', width: 800, height: 600 },
        }],
      },
    ],
  );
  assert.equal(artifacts.length, 2);
  assert.equal(artifacts[0].preview, undefined);
  assert.equal(artifacts[1].preview, undefined);
});

test('extractPlanSteps 不把没有 artifactRefs 的内部 Evidence 当作用户产物', () => {
  const steps = extractPlanSteps(
    {
      tasks: [
        { taskId: 'internal', title: '内部追溯', status: 'completed', evidenceRefs: ['tool-result://call-secret'] },
      ],
    },
    [{ evidenceRef: 'tool-result://call-secret', artifactRefs: [] }],
  );
  assert.equal(steps?.[0].artifacts, undefined);
});

test('extractPlanSteps caps each task artifact list to keep renderer DOM bounded', () => {
  const evidenceRefs = Array.from({ length: MAX_TASK_OVERVIEW_ARTIFACTS + 12 }, (_, index) => `ev-${index}`);
  const steps = extractPlanSteps(
    {
      tasks: [{ taskId: 'many', title: '大量证据', status: 'completed', evidenceRefs }],
    },
    evidenceRefs.map((evidenceRef, index) => ({
      evidenceRef,
      artifactRefs: [`local-shell-artifact://shell-${index}/stdout`],
      userArtifacts: [{ kind: 'file', ref: `file:///work/result-${index}.txt`, label: `结果文件 ${index + 1}` }],
    })),
  );
  assert.equal(steps?.[0].artifacts?.length, MAX_TASK_OVERVIEW_ARTIFACTS);
});

test('aggregator artifact projection never reads the full EvidenceIndex', () => {
  let requestedRefs = [];
  const plan = {
    planId: 'plan-artifacts',
    conversationId: 'conversation-artifacts',
    title: '有产物的任务',
    status: 'executing',
    updatedAt: '2026-08-16T04:00:00.000Z',
    targetWorkspacePath: '/work/peer_agent',
    runner: { status: 'running', currentTaskId: 'leaf' },
    tasks: [
      {
        taskId: 'leaf',
        title: '生成截图',
        status: 'completed',
        evidenceRefs: ['evidence-shot'],
      },
    ],
  };
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [plan],
      listEvidenceIndex: () => {
        throw new Error('full EvidenceIndex must stay out of taskOverview:list');
      },
      findEvidenceIndexRecords: (refs) => {
        requestedRefs = refs;
        return [
          {
            evidenceRef: 'evidence-shot',
            createdAt: '2026-08-16T04:00:00.000Z',
            artifactRefs: ['local-browser-artifact://shot-1/metadata'],
            userArtifacts: [{
              kind: 'image',
              ref: 'local-browser-artifact://shot-1/screenshot',
              label: '界面截图',
            }],
          },
        ];
      },
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-artifacts',
        title: '有产物的任务',
        workspacePath: '/work/peer_agent',
        updatedAt: '2026-08-16T04:00:00.000Z',
      },
    ],
  });

  const item = agg.listTaskOverview({ activeWithinMs: 0 })[0];
  assert.deepEqual(requestedRefs, ['evidence-shot']);
  assert.equal(item.planSteps[0].artifacts[0].kind, 'image');
});

test('toGoalPlanSnapshot preserves waiting_user for action-owner projection', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p-waiting',
    status: 'executing',
    title: '等待选择',
    runner: { status: 'waiting_user', blockedReason: 'requested_user_input' },
  });
  assert.equal(snapshot.runnerStatus, 'waiting_user');
});

test('toGoalPlanSnapshot 写入 planSteps', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p-steps',
    status: 'executing',
    title: '推进卡片',
    runner: { status: 'running', currentTaskId: 's2' },
    tasks: [
      { taskId: 's1', title: '协议字段', status: 'completed' },
      { taskId: 's2', title: 'UI 列表', status: 'running' },
    ],
    progress: { completed: 1, total: 2 },
  });
  assert.deepEqual(snapshot.planSteps, [
    { taskId: 's1', title: '协议字段', status: 'completed' },
    { taskId: 's2', title: 'UI 列表', status: 'running', current: true },
  ]);
});

test('toAutomationSnapshot 联合 Definition 与最新 Run', () => {
  const snapshot = toAutomationSnapshot(
    { automationId: 'a1', name: '发布检查', status: 'active', workspacePath: '/x/peer-knowledge' },
    { runId: 'r1', status: 'waiting_permission', updatedAt: '2026-08-07T03:00:00Z' },
  );
  assert.equal(snapshot.automationId, 'a1');
  assert.equal(snapshot.runId, 'r1');
  assert.equal(snapshot.definitionStatus, 'active');
  assert.equal(snapshot.runStatus, 'waiting_permission');
  assert.equal(snapshot.title, '发布检查');
  assert.equal(snapshot.workspaceLabel, 'peer-knowledge');
});

test('toAutomationSnapshot definition 用 id 兜底 automationId', () => {
  const snapshot = toAutomationSnapshot({ id: 'a9', name: 'x', status: 'active' });
  assert.equal(snapshot.automationId, 'a9');
});

// ---------------------------------------------------------------------------
// 排序
// ---------------------------------------------------------------------------

test('sortTaskOverview 按行动权分组排序', () => {
  const items = [
    { taskId: 't1', actionRight: 'terminal' },
    { taskId: 't2', actionRight: 'peer_advancing' },
    { taskId: 't3', actionRight: 'needs_you' },
    { taskId: 't4', actionRight: 'result_ready' },
    { taskId: 't5', actionRight: 'paused' },
  ];
  const sorted = sortTaskOverview(items);
  assert.deepEqual(
    sorted.map((i) => i.actionRight),
    ['needs_you', 'result_ready', 'peer_advancing', 'paused', 'terminal'],
  );
});

test('sortTaskOverview 同组按最近活跃时间倒序', () => {
  const items = [
    { taskId: 'old', actionRight: 'needs_you', lastActiveAt: '2026-08-01T00:00:00Z' },
    { taskId: 'new', actionRight: 'needs_you', lastActiveAt: '2026-08-07T00:00:00Z' },
  ];
  const sorted = sortTaskOverview(items);
  assert.deepEqual(sorted.map((i) => i.taskId), ['new', 'old']);
});

// ---------------------------------------------------------------------------
// 聚合器端到端
// ---------------------------------------------------------------------------

test('createTaskOverviewAggregator 聚合两 store 并投影', () => {
  const goalPlanStore = {
    listPlanDetails: () => [
      {
        planId: 'p1',
        status: 'awaiting_approval',
        title: '原型实现',
        targetWorkspacePath: '/x/peer_agent',
        progress: { completed: 0, total: 5 },
        updatedAt: '2026-08-07T01:00:00Z',
        conversationId: 'c1',
      },
      {
        planId: 'p2',
        status: 'executing',
        runner: { status: 'running' },
        title: '回归验证',
        originWorkspacePath: '/x/peer_agent',
        progress: { completed: 7, total: 9 },
        updatedAt: '2026-08-07T02:00:00Z',
      },
    ],
  };
  const automationStore = {
    listDefinitions: () => [
      { automationId: 'a1', name: '发布检查', status: 'active', workspacePath: '/x/peer-knowledge' },
    ],
    listRuns: () => [{
      runId: 'r1',
      automationId: 'a1',
      status: 'waiting_permission',
      createdAt: '2026-08-07T03:00:00Z',
      updatedAt: '2026-08-07T03:00:00Z',
    }],
  };
  const agg = createTaskOverviewAggregator({ goalPlanStore, automationStore });
  // activeWithinMs: 0 关闭时间窗，避免 fixture 日期相对真实 now 过期
  const items = agg.listTaskOverview({ activeWithinMs: 0 });

  assert.equal(items.length, 3);
  // needs_you 两条在前（waiting_permission + awaiting_approval），peer_advancing 在后
  assert.equal(items[0].actionRight, 'needs_you');
  assert.equal(items[1].actionRight, 'needs_you');
  assert.equal(items[2].actionRight, 'peer_advancing');
  // 投影来源正确
  assert.equal(items[0].source, 'automation');
  assert.equal(items[1].source, 'goal_plan');
  // GoalPlan 带 planProgress，Automation 不带
  assert.deepEqual(items[1].planProgress, { completed: 0, total: 5 });
  assert.equal(items[0].planProgress, undefined);
});

test('聚合器对 store 抛错容错（返回空而非崩溃）', () => {
  const goalPlanStore = {
    listPlanDetails: () => {
      throw new Error('store corrupted');
    },
  };
  const automationStore = {
    listDefinitions: () => {
      throw new Error('store corrupted');
    },
    listRuns: () => [],
  };
  const agg = createTaskOverviewAggregator({ goalPlanStore, automationStore });
  assert.deepEqual(agg.listTaskOverview(), []);
});

test('聚合器依赖校验', () => {
  assert.throws(() => createTaskOverviewAggregator({}), TypeError);
  assert.throws(
    () =>
      createTaskOverviewAggregator({
        goalPlanStore: { listPlanDetails: () => [] },
        automationStore: { listDefinitions: () => [] }, // 缺 listRuns
      }),
    TypeError,
  );
});

// ---------------------------------------------------------------------------
// 数据边界：Workspace / 终态 / 活跃窗口 / limit
// ---------------------------------------------------------------------------

const NOW = Date.parse('2026-08-08T12:00:00.000Z');
const RECENT = '2026-08-07T12:00:00.000Z'; // 功能上线前 → 存量祖父化
const STALE = '2026-07-01T12:00:00.000Z';
/** 功能上线后的新完成（不再进工作台验收） */
const POST_CUTOFF = '2026-08-08T11:30:00.000Z';

test('isGoalPlanInScope：completed 默认不进工作台；自检/交回未结束才留下', () => {
  assert.equal(
    isGoalPlanInScope(
      { planId: 'p', status: 'failed', updatedAt: RECENT, targetWorkspacePath: '/x/peer_agent' },
      { nowMs: NOW },
    ),
    false,
  );
  assert.equal(
    isGoalPlanInScope(
      { planId: 'p', status: 'executing', updatedAt: RECENT, targetWorkspacePath: '/x/peer_agent' },
      { nowMs: NOW },
    ),
    true,
  );
  // 存量（上线前）completed：祖父化为已结束 → 工作台不进
  assert.equal(
    isGoalPlanInScope(
      { planId: 'p', status: 'completed', updatedAt: RECENT, targetWorkspacePath: '/x/peer_agent' },
      { nowMs: NOW },
    ),
    false,
  );
  assert.equal(
    isGoalPlanInScope(
      { planId: 'p', status: 'completed', updatedAt: STALE, targetWorkspacePath: '/x/peer_agent' },
      { nowMs: NOW },
    ),
    false,
  );
  // 上线后 completed 也不进工作台（取消验收卡点）
  assert.equal(
    isGoalPlanInScope(
      { planId: 'p', status: 'completed', updatedAt: POST_CUTOFF, targetWorkspacePath: '/x/peer_agent' },
      { nowMs: NOW },
    ),
    false,
  );
  // 显式已验收 / 存量：历史 includeTerminal 纳入
  assert.equal(
    isGoalPlanInScope(
      {
        planId: 'p',
        status: 'completed',
        updatedAt: RECENT,
        targetWorkspacePath: '/x/peer_agent',
      },
      { nowMs: NOW, includeTerminal: true },
    ),
    true,
  );
  assert.equal(
    isGoalPlanInScope(
      {
        planId: 'p',
        status: 'completed',
        updatedAt: POST_CUTOFF,
        targetWorkspacePath: '/x/peer_agent',
        resultAcceptance: { acceptedAt: POST_CUTOFF, acceptedBy: 'user' },
      },
      { nowMs: NOW },
    ),
    false,
  );
});

test('已验收仅有 deliveryBinding 不进工作台，真实交回中仍进工作台', () => {
  const acceptedOnly = {
    planId: 'accepted-route-only',
    status: 'completed',
    updatedAt: POST_CUTOFF,
    targetWorkspacePath: '/x/peer_agent',
    resultAcceptance: { acceptedAt: POST_CUTOFF, acceptedBy: 'user' },
    deliveryBinding: {
      repoId: 'peer_agent',
      targetBranch: 'PeerAgent/0.0.5',
      executionIsolation: 'worktree',
    },
  };
  const delivering = {
    ...acceptedOnly,
    planId: 'accepted-delivering',
    deliveryHandoff: { status: 'delivering', updatedAt: POST_CUTOFF },
  };

  assert.equal(isGoalPlanInScope(acceptedOnly, { nowMs: NOW }), false);
  assert.equal(isGoalPlanInScope(acceptedOnly, { nowMs: NOW, includeTerminal: true }), true);
  assert.equal(isGoalPlanMetaCandidate(acceptedOnly, { includeTerminal: false }), false);
  assert.equal(isGoalPlanMetaCandidate(acceptedOnly, { includeTerminal: true }), true);

  assert.equal(isGoalPlanInScope(delivering, { nowMs: NOW }), true);
  assert.equal(isGoalPlanMetaCandidate(delivering, { includeTerminal: false }), true);
});

test('历史 includeTerminal 把 completed 当作终态候选', () => {
  const unaccepted = {
    planId: 'unaccepted-done',
    status: 'completed',
    updatedAt: POST_CUTOFF,
    targetWorkspacePath: '/x/peer_agent',
  };
  const accepted = {
    ...unaccepted,
    planId: 'accepted-done',
    resultAcceptance: { acceptedAt: POST_CUTOFF, acceptedBy: 'user' },
  };
  const failed = {
    planId: 'failed-done',
    status: 'failed',
    updatedAt: POST_CUTOFF,
    targetWorkspacePath: '/x/peer_agent',
  };

  assert.equal(isGoalPlanMetaCandidate(unaccepted, { includeTerminal: false }), false);
  assert.equal(isGoalPlanMetaCandidate(unaccepted, { includeTerminal: true }), true);
  assert.equal(isGoalPlanMetaCandidate(accepted, { includeTerminal: true }), true);
  assert.equal(isGoalPlanMetaCandidate(failed, { includeTerminal: true }), true);
});

test('历史列表先把 limit 传给详情读取，且不展开同会话亲戚', () => {
  const calls = [];
  const siblingCalls = [];
  const recentAccepted = {
    planId: 'accepted-recent',
    status: 'completed',
    title: '最近验收',
    updatedAt: POST_CUTOFF,
    targetWorkspacePath: '/x/peer_agent',
    conversationId: 'conv-hist',
    resultAcceptance: { acceptedAt: POST_CUTOFF, acceptedBy: 'user' },
  };
  const goalPlanStore = {
    listPlanDetails: (options) => {
      calls.push({ kind: 'all', limit: options?.limit, filter: typeof options?.candidateFilter });
      return [recentAccepted];
    },
    listPlanDetailsByConversation: (conversationId) => {
      siblingCalls.push(conversationId);
      return [{
        planId: 'sibling-old',
        status: 'completed',
        title: '同会话旧计划',
        conversationId,
        updatedAt: STALE,
        targetWorkspacePath: '/x/peer_agent',
        resultAcceptance: { acceptedAt: STALE, acceptedBy: 'user' },
      }];
    },
    getPlan: () => null,
  };
  const agg = createTaskOverviewAggregator({
    goalPlanStore,
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [],
  });

  const items = agg.listTaskOverview({ includeTerminal: true, limit: 12 });
  assert.deepEqual(calls, [{ kind: 'all', limit: 12, filter: 'function' }]);
  assert.deepEqual(siblingCalls, []);
  assert.equal(items.length, 1);
  assert.equal(items[0].taskId, 'accepted-recent');
});

test('workspace overview 使用按工作区读取接口，全局 overview 传入 candidateFilter', () => {
  const calls = [];
  const goalPlanStore = {
    listPlanDetails: (options) => {
      calls.push(['all', typeof options?.candidateFilter]);
      return [];
    },
    listPlanDetailsByWorkspace: (workspacePath, options) => {
      calls.push(['workspace', workspacePath, typeof options?.candidateFilter]);
      return [];
    },
  };
  const agg = createTaskOverviewAggregator({
    goalPlanStore,
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [],
  });

  agg.listTaskOverview({ workspacePath: '/tmp/workspace-a', includeTerminal: false });
  agg.listTaskOverview({ includeTerminal: false });

  assert.deepEqual(calls, [
    ['workspace', '/tmp/workspace-a', 'function'],
    ['all', 'function'],
  ]);
});

test('global TaskOverview candidateFilter skips grandfathered completed before hydrate', () => {
  const hydrated = [];
  const metas = [
    {
      planId: 'old-done',
      status: 'completed',
      title: '存量完成',
      updatedAt: STALE,
      targetWorkspacePath: '/x/peer_agent',
    },
    {
      planId: 'live',
      status: 'executing',
      title: '执行中',
      updatedAt: POST_CUTOFF,
      targetWorkspacePath: '/x/peer_agent',
      runner: { status: 'running' },
    },
  ];
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: ({ candidateFilter } = {}) => metas
        .filter((meta) => !candidateFilter || candidateFilter(meta))
        .map((meta) => {
          hydrated.push(meta.planId);
          return meta;
        }),
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [],
  });

  const items = agg.listTaskOverview({ includeTerminal: false, activeWithinMs: 0 });
  assert.deepEqual(hydrated, ['live']);
  assert.deepEqual(items.map((item) => item.taskId), ['live']);
});

test('isPlanResultAccepted：显式验收与存量祖父化', () => {
  assert.equal(
    isPlanResultAccepted({
      status: 'completed',
      resultAcceptance: { acceptedAt: POST_CUTOFF, acceptedBy: 'user' },
    }),
    true,
  );
  assert.equal(
    isPlanResultAccepted({ status: 'completed', updatedAt: STALE }),
    true,
  );
  assert.equal(
    isPlanResultAccepted({ status: 'completed', updatedAt: RECENT }),
    true,
  );
  assert.equal(
    isPlanResultAccepted({ status: 'completed', updatedAt: POST_CUTOFF }),
    false,
  );
  assert.ok(RESULT_ACCEPTANCE_REQUIRED_SINCE);
  assert.ok(POST_CUTOFF >= RESULT_ACCEPTANCE_REQUIRED_SINCE);
});

test('completed 默认不进工作台；includeTerminal 才进历史', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        {
          planId: 'done-1',
          status: 'completed',
          title: '缓存命中率专项：定位并修复命中率低的问题',
          updatedAt: POST_CUTOFF,
          targetWorkspacePath: '/x/peer_agent',
          conversationId: 'conv-1',
          progress: { completed: 7, total: 7 },
        },
        {
          planId: 'old-done',
          status: 'completed',
          title: '很久以前完成的',
          updatedAt: STALE,
          targetWorkspacePath: '/x/peer_agent',
        },
        {
          planId: 'legacy-recent',
          status: 'completed',
          title: '上线前完成的',
          updatedAt: RECENT,
          targetWorkspacePath: '/x/peer_agent',
        },
        {
          planId: 'accepted-done',
          status: 'completed',
          title: '已确认验收',
          updatedAt: POST_CUTOFF,
          targetWorkspacePath: '/x/peer_agent',
          resultAcceptance: { acceptedAt: POST_CUTOFF, acceptedBy: 'user' },
        },
      ],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const items = agg.listTaskOverview({
    workspacePath: '/x/peer_agent',
    activeWithinMs: 0,
  });
  assert.equal(items.length, 0);

  const history = agg.listTaskOverview({
    workspacePath: '/x/peer_agent',
    includeTerminal: true,
    activeWithinMs: 0,
  });
  assert.ok(history.some((item) => item.taskId === 'done-1' && item.actionRight === 'terminal'));
  assert.ok(history.every((item) => item.actionRight === 'terminal'));
});

test('completed 不占工作台；includeTerminal 时全部进历史 terminal', () => {
  const plans = Array.from({ length: 20 }, (_, i) => ({
    planId: `done-${i}`,
    status: 'completed',
    title: `完成 ${i}`,
    updatedAt: POST_CUTOFF,
    targetWorkspacePath: '/x/peer_agent',
  }));
  plans.push({
    planId: 'legacy-1',
    status: 'completed',
    title: '存量完成',
    updatedAt: STALE,
    targetWorkspacePath: '/x/peer_agent',
  });
  plans.push({
    planId: 'accepted-1',
    status: 'completed',
    title: '已完成',
    updatedAt: POST_CUTOFF,
    targetWorkspacePath: '/x/peer_agent',
    resultAcceptance: { acceptedAt: POST_CUTOFF, acceptedBy: 'user' },
  });
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => plans },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const workbench = agg.listTaskOverview({ workspacePath: '/x/peer_agent', limit: 1000 });
  assert.equal(workbench.length, 0);

  const history = agg.listTaskOverview({
    workspacePath: '/x/peer_agent',
    includeTerminal: true,
    activeWithinMs: 0,
    limit: 1000,
  });
  const accepted = history.find((i) => i.taskId === 'accepted-1');
  assert.ok(accepted);
  assert.equal(accepted.actionRight, 'terminal');
  const legacy = history.find((i) => i.taskId === 'legacy-1');
  assert.ok(legacy);
  assert.equal(legacy.actionRight, 'terminal');
});

test('toGoalPlanSnapshot 读取 resultAcceptance → accepted true', () => {
  const snapshot = toGoalPlanSnapshot({
    planId: 'p1',
    status: 'completed',
    title: '已确认',
    resultAcceptance: { acceptedAt: '2026-08-08T12:00:00.000Z', acceptedBy: 'user' },
  });
  assert.equal(snapshot.accepted, true);
});

test('toGoalPlanSnapshot 存量 completed 祖父化 accepted true', () => {
  const legacy = toGoalPlanSnapshot({
    planId: 'legacy',
    status: 'completed',
    title: '旧完成',
    updatedAt: STALE,
  });
  assert.equal(legacy.accepted, true);
  const fresh = toGoalPlanSnapshot({
    planId: 'fresh',
    status: 'completed',
    title: '新完成',
    updatedAt: POST_CUTOFF,
  });
  assert.equal(fresh.accepted, false);
});

test('isGoalPlanInScope 支持 workspace 过滤', () => {
  const plan = {
    planId: 'p',
    status: 'executing',
    updatedAt: RECENT,
    targetWorkspacePath: '/x/peer_agent',
  };
  assert.equal(
    isGoalPlanInScope(plan, { workspacePath: '/x/peer_agent', nowMs: NOW }),
    true,
  );
  assert.equal(
    isGoalPlanInScope(plan, { workspacePath: '/x/other', nowMs: NOW }),
    false,
  );
});

test('跨仓 Goal 按 originWorkspacePath 归属，targetWorkspacePath 仅表示执行仓库', () => {
  const plan = {
    planId: 'cross-workspace',
    status: 'executing',
    title: '跨仓修复工作台',
    updatedAt: RECENT,
    originWorkspacePath: '/x/peer-knowledge',
    targetWorkspacePath: '/x/peer_agent',
  };

  assert.equal(
    isGoalPlanInScope(plan, { workspacePath: '/x/peer-knowledge', nowMs: NOW }),
    true,
  );
  assert.equal(
    isGoalPlanInScope(plan, { workspacePath: '/x/peer_agent', nowMs: NOW }),
    false,
  );

  const snapshot = toGoalPlanSnapshot(plan);
  assert.equal(snapshot.workspaceLabel, 'peer-knowledge');
});

test('isGoalPlanInScope 排除过期活跃窗口', () => {
  assert.equal(
    isGoalPlanInScope(
      { planId: 'p', status: 'executing', updatedAt: STALE, targetWorkspacePath: '/x/peer_agent' },
      { nowMs: NOW, activeWithinMs: 7 * 24 * 60 * 60 * 1000 },
    ),
    false,
  );
});

test('isAutomationInScope 排除终态 run（含 succeeded 方案 A）', () => {
  const def = { automationId: 'a1', status: 'active', workspacePath: '/x/peer_agent' };
  assert.equal(
    isAutomationInScope(def, { runId: 'r', status: 'failed', updatedAt: RECENT }, { nowMs: NOW }),
    false,
  );
  // 方案 A：succeeded 默认不进工作台
  assert.equal(
    isAutomationInScope(def, { runId: 'r', status: 'succeeded', updatedAt: RECENT }, { nowMs: NOW }),
    false,
  );
  assert.equal(
    isAutomationInScope(
      def,
      { runId: 'r', status: 'waiting_permission', updatedAt: RECENT },
      { nowMs: NOW },
    ),
    true,
  );
});

test('listTaskOverview 默认 limit 截断', () => {
  const plans = Array.from({ length: DEFAULT_HOME_LIMIT + 20 }, (_, i) => ({
    planId: `p${i}`,
    status: 'executing',
    title: `t${i}`,
    updatedAt: new Date().toISOString(),
    targetWorkspacePath: '/x/peer_agent',
    runner: { status: 'running' },
    progress: { completed: 1, total: 2 },
  }));
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => plans },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const items = agg.listTaskOverview({ workspacePath: '/x/peer_agent' });
  assert.equal(items.length, DEFAULT_HOME_LIMIT);
});

test('listTaskOverview moves waiting_user GoalPlans out of Peer advancing', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [{
        planId: 'waiting-choice',
        status: 'executing',
        title: '请选择工作区样式',
        updatedAt: RECENT,
        targetWorkspacePath: '/x/peer_agent',
        conversationId: 'c-waiting',
        runner: { status: 'waiting_user', blockedReason: 'requested_user_input' },
        progress: { completed: 1, total: 1 },
      }],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const [item] = agg.listTaskOverview({ workspacePath: '/x/peer_agent', activeWithinMs: 0 });
  assert.equal(item.actionRight, 'needs_you');
  assert.equal(item.needsYouReason, 'user_input');
  assert.equal(item.nextAction, 'answer_question');
  assert.equal(item.statusLabel, '等待你的选择');
});

test('completed + 未消费的 waiting_user：问题优先于 completed（ADR 102 统一契约）', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [{
        planId: 'stale-completed-question',
        status: 'completed',
        title: '仍需用户确认',
        updatedAt: POST_CUTOFF,
        targetWorkspacePath: '/x/peer_agent',
        conversationId: 'c-stale-waiting',
        runner: { status: 'waiting_user', blockedReason: 'requested_user_input' },
        progress: { completed: 1, total: 1 },
      }],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  // completed 仍有未消费的人类门：默认列表必须露出这张卡，且五字段与协议同源
  // （问题优先于 completed）。旧断言把「列表里 0 张」钉成契约——那正是本轮修的缺口，
  // 按已批准目标改为正向断言，不是弱化。
  const items = agg.listTaskOverview({ workspacePath: '/x/peer_agent', activeWithinMs: 0 });
  assert.equal(items.length, 1);
  assert.equal(items[0].source, 'goal_plan');
  assert.equal(items[0].actionRight, 'needs_you');
  assert.equal(items[0].needsYouReason, 'user_input');
  assert.equal(items[0].nextAction, 'answer_question');
  assert.equal(items[0].statusLabel, '等待你的选择');
  assert.equal(items[0].cancelable, true);
  const [item] = agg.listTaskOverview({
    workspacePath: '/x/peer_agent',
    includeTerminal: true,
    activeWithinMs: 0,
  });
  assert.equal(item.actionRight, 'needs_you');
  assert.equal(item.needsYouReason, 'user_input');
  assert.equal(item.nextAction, 'answer_question');
  assert.notEqual(item.statusLabel, '已完成');
});

test('completed + 遗留 runner=running：不再显示运行中，也没有取消入口', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [{
        planId: 'stale-completed-running',
        status: 'completed',
        title: '遗留执行',
        updatedAt: POST_CUTOFF,
        targetWorkspacePath: '/x/peer_agent',
        conversationId: 'c-stale-running',
        runner: { status: 'running' },
        progress: { completed: 1, total: 1 },
      }],
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const [item] = agg.listTaskOverview({
    workspacePath: '/x/peer_agent',
    includeTerminal: true,
    activeWithinMs: 0,
  });
  assert.equal(item.actionRight, 'terminal');
  assert.equal(item.statusLabel, '已完成');
  assert.equal(item.cancelable, false);
});

test('listTaskOverview 默认排除 failed 与 completed；活跃任务仍在', () => {
  const plans = [
    {
      planId: 'old-fail',
      status: 'failed',
      title: '历史失败',
      updatedAt: RECENT,
      targetWorkspacePath: '/x/peer_agent',
      runner: { status: 'blocked' },
    },
    {
      planId: 'done',
      status: 'completed',
      title: '已完成',
      updatedAt: POST_CUTOFF,
      targetWorkspacePath: '/x/peer_agent',
      conversationId: 'c-done',
    },
    {
      planId: 'legacy-done',
      status: 'completed',
      title: '存量完成',
      updatedAt: STALE,
      targetWorkspacePath: '/x/peer_agent',
    },
    {
      planId: 'live',
      status: 'awaiting_approval',
      title: '待批准',
      updatedAt: RECENT,
      targetWorkspacePath: '/x/peer_agent',
    },
  ];
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => plans },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const items = agg.listTaskOverview({ workspacePath: '/x/peer_agent', activeWithinMs: 0 });
  assert.equal(items.length, 1);
  assert.equal(items[0].taskId, 'live');
  assert.equal(items[0].actionRight, 'needs_you');
});

test('conversation-scoped TaskOverview never falls back to hydrating every GoalPlan', () => {
  let fullListCalls = 0;
  let conversationListCalls = 0;
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => {
        fullListCalls += 1;
        throw new Error('conversation query must not hydrate the global plan list');
      },
      listPlanDetailsByConversation: (conversationId) => {
        conversationListCalls += 1;
        assert.equal(conversationId, 'conversation-target');
        return [
          {
            planId: 'plan-target',
            conversationId: 'conversation-target',
            status: 'executing',
            title: '目标会话任务',
            updatedAt: RECENT,
            targetWorkspacePath: '/x/peer_agent',
            runner: { status: 'running' },
          },
        ];
      },
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [
      {
        id: 'conversation-target',
        title: '目标会话',
        workspacePath: '/x/peer_agent',
        updatedAt: RECENT,
      },
      {
        id: 'conversation-unrelated',
        title: '无关会话',
        workspacePath: '/x/peer_agent',
        updatedAt: RECENT,
      },
    ],
  });

  const items = agg.listTaskOverview({
    conversationId: 'conversation-target',
    workspacePath: '/x/peer_agent',
    includeTerminal: true,
    activeWithinMs: 0,
  });

  assert.equal(fullListCalls, 0);
  assert.equal(conversationListCalls, 1);
  assert.deepEqual(items.map((item) => item.conversationId), ['conversation-target']);
});

test('workspace-scoped TaskOverview uses the indexed workspace query instead of the global list', () => {
  let fullListCalls = 0;
  let workspaceListCalls = 0;
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => {
        fullListCalls += 1;
        return [];
      },
      listPlanDetailsByWorkspace: (workspacePath) => {
        workspaceListCalls += 1;
        assert.equal(workspacePath, '/x/peer_agent');
        return [];
      },
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [],
  });

  agg.listTaskOverview({ workspacePath: '/x/peer_agent', activeWithinMs: 0 });

  assert.equal(fullListCalls, 0);
  assert.equal(workspaceListCalls, 1);
});

test('listTaskOverview 会补写已完成计划缺失的 qualityReview，并收成 runner 终态', () => {
  const plan = {
    planId: 'plan-stuck-review',
    conversationId: 'conversation-stuck',
    title: '提交质量环与路由',
    status: 'completed',
    accepted: false,
    updatedAt: '2026-08-13T08:28:04.881Z',
    timing: { completedAt: '2026-08-13T08:28:04.881Z' },
    targetWorkspacePath: '/x/peer_agent',
    deliveryBinding: {
      repoId: 'peer_agent',
      targetBranch: 'PeerAgent/0.0.4',
      targetBranchSource: 'workspace_head',
      targetWorkspacePath: '/x/peer_agent',
      boundAt: '2026-08-13T08:13:37.976Z',
    },
    runner: {
      enabled: true,
      status: 'blocked',
      intent: 'verify',
      phase: 'repair',
    },
    progress: { completed: 4, total: 4 },
    tasks: [
      { taskId: 'audit', title: '核对将提交的文件，排除无关改动', status: 'completed' },
      { taskId: 'stage', title: '只暂存本轮质量环和交付路由文件', status: 'completed' },
      { taskId: 'commit', title: '写提交说明并提交', status: 'completed' },
      { taskId: 'verify', title: '确认提交后工作区不再含本轮文件', status: 'completed' },
    ],
  };
  let recordedReview = null;
  let runnerPatch = null;
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [plan],
      recordQualityReview: (planId, review) => {
        recordedReview = { planId, review };
        plan.qualityReview = review;
        return plan;
      },
      setRunnerState: (planId, patch) => {
        runnerPatch = { planId, patch };
        plan.runner = { ...plan.runner, ...patch };
        return plan;
      },
    },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: () => [],
  });

  const items = agg.listTaskOverview({ includeTerminal: true, activeWithinMs: 0 });

  assert.equal(recordedReview?.planId, 'plan-stuck-review');
  assert.equal(recordedReview?.review?.status, 'passed');
  assert.equal(runnerPatch?.planId, 'plan-stuck-review');
  assert.equal(runnerPatch?.patch?.status, 'completed');
  assert.equal(items.length, 1);
  assert.equal(items[0].actionRight, 'terminal');
  assert.equal(items[0].statusLabel, '已完成');
  assert.equal(items[0].qualityReviewStatus, 'passed');
});

test('expandGoalThreadRelatives 会补同线已验收祖先', () => {
  const parent = {
    planId: 'root',
    title: '实测 OpenRouter 连通性',
    status: 'completed',
    conversationId: 'conv-or',
    resultAcceptance: { acceptedAt: '2026-08-14T01:00:00.000Z' },
  };
  const child = {
    planId: 'latest',
    title: '对接 OpenRouter 渠道',
    status: 'completed',
    conversationId: 'conv-or',
    parentPlanId: 'root',
    rootPlanId: 'root',
  };
  const expanded = expandGoalThreadRelatives(
    {
      getPlan: (planId) => (planId === 'root' ? parent : null),
      listPlanDetailsByConversation: (conversationId) => (
        conversationId === 'conv-or' ? [parent, child] : []
      ),
    },
    [child],
  );
  assert.deepEqual(expanded.map((plan) => plan.planId).sort(), ['latest', 'root']);
  const relationIndex = buildGoalThreadRelationIndex(expanded);
  const inScopeRoots = new Set(['root']);
  assert.equal(isGoalThreadContextPlan(parent, relationIndex, inScopeRoots), true);
});

test('listTaskOverview reuses sibling cards when one live durationMs changes', () => {
  const startedAt = '2026-08-10T00:00:00.000Z';
  const plans = [
    {
      planId: 'plan-a',
      conversationId: 'conv-a',
      title: '任务 A',
      status: 'executing',
      updatedAt: startedAt,
      targetWorkspacePath: '/x/peer_agent',
      timing: { startedAt, activeAccumulatedMs: 10_000 },
    },
    {
      planId: 'plan-b',
      conversationId: 'conv-b',
      title: '任务 B',
      status: 'executing',
      updatedAt: startedAt,
      targetWorkspacePath: '/x/peer_agent',
      timing: { startedAt, activeAccumulatedMs: 20_000 },
    },
    {
      planId: 'plan-c',
      conversationId: 'conv-c',
      title: '任务 C',
      status: 'executing',
      updatedAt: startedAt,
      targetWorkspacePath: '/x/peer_agent',
      timing: { startedAt, activeAccumulatedMs: 30_000 },
    },
    {
      planId: 'plan-d',
      conversationId: 'conv-d',
      title: '任务 D',
      status: 'executing',
      updatedAt: startedAt,
      targetWorkspacePath: '/x/peer_agent',
      timing: { startedAt, activeAccumulatedMs: 40_000 },
    },
  ];
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => plans,
      getPlan: () => null,
    },
    automationStore: {
      listDefinitions: () => [],
      listRuns: () => [],
    },
  });
  const first = agg.listTaskOverview({ includeTerminal: false, activeWithinMs: 0 });
  const firstById = Object.fromEntries(first.map((item) => [item.taskId, item]));
  plans[1] = {
    ...plans[1],
    title: '任务 B 进度变了',
  };
  const second = agg.listTaskOverview({ includeTerminal: false, activeWithinMs: 0 });
  const secondById = Object.fromEntries(second.map((item) => [item.taskId, item]));
  assert.equal(secondById['plan-a'], firstById['plan-a']);
  assert.equal(secondById['plan-c'], firstById['plan-c']);
  assert.equal(secondById['plan-d'], firstById['plan-d']);
  assert.notEqual(secondById['plan-b'], firstById['plan-b']);
  assert.equal(secondById['plan-b'].title, '任务 B 进度变了');
});


test('automation projection lists runs once instead of per definition', () => {
  let listRunsCalls = 0;
  const automationStore = {
    listDefinitions: () => ([
      { automationId: 'a1', name: 'A1', status: 'active', workspacePath: '/x/a' },
      { automationId: 'a2', name: 'A2', status: 'active', workspacePath: '/x/b' },
    ]),
    listRuns: (params = {}) => {
      listRunsCalls += 1;
      assert.equal(params.automationId, undefined);
      return [
        { runId: 'r2', automationId: 'a2', status: 'running', createdAt: '2026-08-07T04:00:00Z', updatedAt: '2026-08-07T04:00:00Z' },
        { runId: 'r1', automationId: 'a1', status: 'waiting_permission', createdAt: '2026-08-07T03:00:00Z', updatedAt: '2026-08-07T03:00:00Z' },
        { runId: 'r0', automationId: 'a1', status: 'succeeded', createdAt: '2026-08-07T02:00:00Z', updatedAt: '2026-08-07T02:00:00Z' },
      ];
    },
  };
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => [] },
    automationStore,
  });
  const items = agg.listTaskOverview({ activeWithinMs: 0 });
  assert.equal(listRunsCalls, 1);
  const byId = Object.fromEntries(items.filter((item) => item.source === 'automation').map((item) => [item.automationId ?? item.taskId, item]));
  // latest run per automation
  assert.equal(items.filter((item) => item.source === 'automation').length, 2);
});

test('conversation projection asks listConversations without messageCount backfill', () => {
  /** @type {object|null} */
  let seenParams = null;
  const agg = createTaskOverviewAggregator({
    goalPlanStore: { listPlanDetails: () => [] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listConversations: (params) => {
      seenParams = params;
      return [];
    },
  });
  agg.listTaskOverview({ activeWithinMs: 0 });
  assert.equal(seenParams?.includeMessageCount, false);
  assert.equal(seenParams?.status, 'active');
});

test('same-source BLOCKED_ENV handoffs collapse to one workbench decision card', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        {
          planId: 'plan-a',
          conversationId: 'conversation-a',
          status: 'completed',
          title: '画高保真产品稿',
          updatedAt: '2026-08-26T10:00:00.000Z',
          deliveryBinding: { targetBranch: '0.0.9' },
          deliveryHandoff: {
            status: 'stopped',
            targetBranch: '0.0.9',
            stoppedReason: 'target_checkout_dirty',
            verdict: 'BLOCKED_ENV',
          },
        },
        {
          planId: 'plan-b',
          conversationId: 'conversation-b',
          status: 'completed',
          title: '合回 Goal 卡标记',
          updatedAt: '2026-08-26T11:00:00.000Z',
          deliveryBinding: { targetBranch: '0.0.9' },
          deliveryHandoff: {
            status: 'stopped',
            targetBranch: '0.0.9',
            stoppedReason: 'target_checkout_dirty',
            verdict: 'BLOCKED_ENV',
          },
        },
        {
          planId: 'plan-lock',
          conversationId: 'conversation-lock',
          status: 'completed',
          title: '清理过期 Worktree',
          updatedAt: '2026-08-26T12:00:00.000Z',
          deliveryBinding: { targetBranch: '0.0.9' },
          deliveryHandoff: {
            status: 'stopped',
            targetBranch: '0.0.9',
            stoppedReason: 'git_lock',
            verdict: 'BLOCKED_ENV',
          },
        },
        {
          planId: 'plan-conflict',
          conversationId: 'conversation-c',
          status: 'completed',
          title: '真冲突任务',
          updatedAt: '2026-08-26T12:00:00.000Z',
          deliveryBinding: { targetBranch: '0.0.9' },
          deliveryHandoff: {
            status: 'stopped',
            targetBranch: '0.0.9',
            stoppedReason: 'merge_conflict_untracked',
            verdict: 'CONFLICT',
            conflicts: [{ path: 'demo/product-hifi.html' }],
          },
        },
      ],
    },
    conversationStore: { listConversations: () => [] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const items = agg.listTaskOverview({ includeTerminal: false, activeWithinMs: 0 });
  const envBlocked = items.filter((item) => item.deliveryHandoffVerdict === 'BLOCKED_ENV');
  const conflicts = items.filter((item) => item.deliveryHandoffVerdict === 'CONFLICT');
  assert.equal(envBlocked.length, 1);
  assert.equal(envBlocked[0].title, '3 件事已经做完，等进 0.0.9');
  assert.equal(envBlocked[0].currentGoalTitle, '挡住它们的是这条线上的未提交改动');
  assert.equal(envBlocked[0].conversationId, undefined);
  assert.equal(envBlocked[0].deliveryTargetBranch, '0.0.9');
  assert.deepEqual(envBlocked[0].blockedPlanIds, ['plan-a', 'plan-b', 'plan-lock']);
  assert.deepEqual(envBlocked[0].blockedPlanTitles, ['画高保真产品稿', '合回 Goal 卡标记', '清理过期 Worktree']);
  assert.equal(conflicts.length, 1);
  assert.equal(conflicts[0].title, '真冲突任务');
  assert.equal(typeof collapseEnvBlockedHandoffs, 'function');
});

test('merge_conflict without verdict is not source-block', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        {
          planId: 'plan-rebase',
          conversationId: 'conversation-rebase',
          status: 'completed',
          title: '重做版本地图交互 Demo',
          updatedAt: '2026-08-27T06:38:14.476Z',
          deliveryBinding: {
            targetBranch: '0.0.9',
            targetWorkspacePath: '/Users/liangyin/Documents/DEV/github/peer_agent',
          },
          deliveryHandoff: {
            status: 'stopped',
            targetBranch: '0.0.9',
            stoppedReason: 'merge_conflict',
          },
        },
        {
          planId: 'plan-dirty',
          conversationId: 'conversation-dirty',
          status: 'completed',
          title: '源头脏文件任务',
          updatedAt: '2026-08-27T06:38:14.476Z',
          deliveryBinding: {
            targetBranch: '0.0.9',
            targetWorkspacePath: '/Users/liangyin/Documents/DEV/github/peer_agent',
          },
          deliveryHandoff: {
            status: 'stopped',
            targetBranch: '0.0.9',
            stoppedReason: 'target_checkout_dirty',
            verdict: 'BLOCKED_ENV',
          },
        },
      ],
    },
    conversationStore: { listConversations: () => [] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const items = agg.listTaskOverview({ includeTerminal: false, activeWithinMs: 0 });
  const sourceBlocks = items.filter((item) => String(item.taskId || '').startsWith('source-block:'));
  const conflicts = items.filter((item) => item.deliveryHandoffVerdict === 'CONFLICT');
  assert.equal(sourceBlocks.length, 1);
  assert.equal(sourceBlocks[0].title, '1 件事已经做完，等进 0.0.9');
  assert.deepEqual(sourceBlocks[0].blockedPlanIds, ['plan-dirty']);
  assert.equal(conflicts.length, 1);
  assert.equal(conflicts[0].taskId, 'plan-rebase');
  assert.equal(conflicts[0].title, '重做版本地图交互 Demo');
  assert.ok(!String(conflicts[0].taskId || '').startsWith('source-block:'));
});

test('cancelled declined plans leave needs_you and are not source-block', () => {
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        {
          planId: 'plan-declined',
          conversationId: 'conversation-demo',
          status: 'cancelled',
          title: '画高保真产品稿',
          updatedAt: '2026-08-27T07:00:00.000Z',
          deliveryBinding: {
            targetBranch: '0.0.9',
            targetWorkspacePath: '/Users/liangyin/Documents/DEV/github/peer_agent',
          },
          deliveryHandoff: {
            status: 'stopped',
            targetBranch: '0.0.9',
            stoppedReason: 'merge_conflict',
            verdict: 'CONFLICT',
          },
        },
      ],
    },
    conversationStore: { listConversations: () => [] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
  });
  const items = agg.listTaskOverview({ includeTerminal: false, activeWithinMs: 0 });
  assert.equal(items.length, 0);
  assert.equal(items.some((item) => item.actionRight === 'needs_you'), false);
  assert.equal(items.some((item) => String(item.taskId || '').startsWith('source-block:')), false);
});

// ---------------------------------------------------------------------------
// ADR102 §12.8.5：门卡不新开会话维度 —— 同一会话只留最新一张计划卡。
// ---------------------------------------------------------------------------

const dedupeConversation = (updatedAt) => ({
  id: 'conversation-dedupe-gates',
  title: '两个门',
  workspacePath: '/work/peer_agent',
  updatedAt,
  // 已读水位晚于更新：断言的是生命周期语义，不是「有未读」。
  lastReadAt: '2026-08-09T09:00:00.000Z',
});

const budgetGatePlan = (planId, title, updatedAt) => ({
  planId,
  conversationId: 'conversation-dedupe-gates',
  title,
  status: 'completed',
  delegated: true,
  runner: { status: 'budget_exhausted' },
  workspacePath: '/work/peer_agent',
  updatedAt,
});

test('aggregator 同一会话多个门只留最新一张（不再一个会话两张门卡）', () => {
  // 修复前实测：count=2，plan-gate-old 与 plan-gate-new 各一张，违反 §12.8.5
  // 「本轮不引入『一个会话多张门卡』的新交互」。
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        budgetGatePlan('plan-gate-old', '旧门：预算耗尽', '2026-08-09T02:00:00.000Z'),
        budgetGatePlan('plan-gate-new', '新门：预算耗尽', '2026-08-09T05:00:00.000Z'),
      ],
    },
    conversationStore: { listConversations: () => [dedupeConversation('2026-08-09T05:00:00.000Z')] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listActiveStreams: () => [],
  });
  const items = agg
    .listTaskOverview({ includeTerminal: false, activeWithinMs: 0 })
    .filter((item) => item.source === 'goal_plan');
  assert.equal(items.length, 1);
  // 留下的是最新那张门卡，且仍然是人类决策（不能因为去重把门变成「已完成」）。
  assert.equal(items[0].taskId, 'plan-gate-new');
  assert.equal(items[0].actionRight, 'needs_you');
  assert.equal(items[0].statusLabel, '预算已耗尽');
});

test('aggregator 同会话已有更新计划时，旧门卡不单独成卡（最新计划去重）', () => {
  // 修复前实测：count=2，旧门卡与更新的推进中计划同时出现。
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        budgetGatePlan('plan-gate-old', '旧门：预算耗尽', '2026-08-09T02:00:00.000Z'),
        {
          planId: 'plan-exec-new',
          conversationId: 'conversation-dedupe-gates',
          title: '更新的推进中计划',
          status: 'executing',
          workspacePath: '/work/peer_agent',
          updatedAt: '2026-08-09T06:00:00.000Z',
        },
      ],
    },
    conversationStore: { listConversations: () => [dedupeConversation('2026-08-09T06:00:00.000Z')] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listActiveStreams: () => [],
  });
  const items = agg.listTaskOverview({ includeTerminal: false, activeWithinMs: 0 });
  const goalPlanItems = items.filter((item) => item.source === 'goal_plan');
  assert.equal(goalPlanItems.length, 1);
  assert.equal(goalPlanItems[0].taskId, 'plan-exec-new');
  assert.equal(
    items.some((item) => item.taskId === 'plan-gate-old'),
    false,
  );
});

test('aggregator 仍保留 completed live handoff 的独立投影（去重不能吞掉交回中）', () => {
  // 与上一条成对：门卡受会话级最新计划去重约束，但「仍在合进源头」的 live
  // handoff 必须保持原有独立投影语义，不能被同会话更新计划盖掉。
  const agg = createTaskOverviewAggregator({
    goalPlanStore: {
      listPlanDetails: () => [
        {
          planId: 'plan-live-delivering',
          conversationId: 'conversation-dedupe-gates',
          title: '交回中',
          status: 'completed',
          workspacePath: '/work/peer_agent',
          updatedAt: '2026-08-09T03:00:00.000Z',
          deliveryBinding: { targetBranch: '0.0.9' },
          deliveryHandoff: { status: 'delivering' },
        },
        {
          planId: 'plan-exec-new',
          conversationId: 'conversation-dedupe-gates',
          title: '更新的推进中计划',
          status: 'executing',
          workspacePath: '/work/peer_agent',
          updatedAt: '2026-08-09T06:00:00.000Z',
        },
      ],
    },
    conversationStore: { listConversations: () => [dedupeConversation('2026-08-09T06:00:00.000Z')] },
    automationStore: { listDefinitions: () => [], listRuns: () => [] },
    listActiveStreams: () => [],
  });
  const items = agg
    .listTaskOverview({ includeTerminal: false, activeWithinMs: 0 })
    .filter((item) => item.source === 'goal_plan');
  assert.equal(items.length, 2);
  assert.ok(items.some((item) => item.taskId === 'plan-live-delivering'));
  assert.ok(items.some((item) => item.taskId === 'plan-exec-new'));
});

// ---------------------------------------------------------------------------
// isCompletedPlanGateCandidate：默认活跃窗必须有正例，且时间窗不得代替验收判断。
// ---------------------------------------------------------------------------

test('isCompletedPlanGateCandidate 默认 7 天活跃窗内保留门卡，窗外不成门卡', () => {
  assert.equal(DEFAULT_ACTIVE_WITHIN_MS, 7 * 24 * 60 * 60 * 1000);
  const nowMs = Date.parse('2026-08-20T00:00:00.000Z');
  // 正例：不传 activeWithinMs，走生产默认值。此前唯一的绿例是 activeWithinMs: 0
  // （等于关闭时间窗），默认窗内从来没有正例，等于没人验证过真实默认行为。
  const inWindowGate = {
    planId: 'plan-gate-in-window',
    status: 'completed',
    updatedAt: '2026-08-18T00:00:00.000Z',
  };
  assert.equal(isCompletedPlanGateCandidate(inWindowGate, { nowMs }), true);
  // 反例：同样形状、只是超出默认 7 天窗，必须不成门卡。
  const outOfWindowGate = {
    planId: 'plan-gate-out-of-window',
    status: 'completed',
    updatedAt: '2026-08-01T00:00:00.000Z',
  };
  assert.equal(isCompletedPlanGateCandidate(outOfWindowGate, { nowMs }), false);
});

test('isCompletedPlanGateCandidate 已验收与祖父化即使落在默认窗内也不成门卡', () => {
  const nowMs = Date.parse('2026-08-20T00:00:00.000Z');
  // 已验收：有真实验收事实，不是待决策。
  const acceptedGate = {
    planId: 'plan-gate-accepted',
    status: 'completed',
    updatedAt: '2026-08-18T00:00:00.000Z',
    resultAcceptance: { acceptedAt: '2026-08-18T01:00:00.000Z' },
  };
  assert.equal(isPlanResultAccepted(acceptedGate), true);
  assert.equal(isCompletedPlanGateCandidate(acceptedGate, { nowMs }), false);
  // 祖父化：completed 早于验收要求生效，不能因为 updatedAt 新鲜就当成门。
  const grandfatheredGate = {
    planId: 'plan-gate-grandfathered',
    status: 'completed',
    completedAt: '2025-01-01T00:00:00.000Z',
    updatedAt: '2026-08-18T00:00:00.000Z',
  };
  assert.equal(isPlanResultAccepted(grandfatheredGate), true);
  assert.equal(isCompletedPlanGateCandidate(grandfatheredGate, { nowMs }), false);
});
