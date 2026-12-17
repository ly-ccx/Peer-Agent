import assert from 'node:assert/strict';
import test from 'node:test';
import type {
  MatterProjectionV2 as Matter,
  ReadProjectionV1Response as Snapshot,
  TurnAttemptProjection as Attempt,
} from '@peer-agent/protocol';
import type { BotConversationViewRow } from './botReplyContinuity';
import type { BotChatMessage } from './botConversationState';
import {
  activeFailedAttempts,
  attemptAnchorKeys,
  filterRowsForProjection,
  partitionAnchoredAttempts,
  partitionAnchoredReceipts,
  partitionQuietRail,
  projectionStatusLabel,
  projectionStatusTone,
  selectBottomReceipts,
  userRowAttemptKeys,
} from './projectionAnchoring.ts';

function makeMessage(overrides: Partial<BotChatMessage> = {}): BotChatMessage {
  return {
    id: 'msg-user-1',
    kind: 'user_input',
    role: 'user',
    content: '滴滴滴 还活着吗',
    createdAt: '2026-12-17T06:00:00Z',
    cards: [],
    replyTo: [],
    sources: [],
    marks: [],
    dispositions: [],
    rounds: [],
    meta: {},
    proactive: false,
    quoteRefs: [],
    separatorLabel: '',
    ...overrides,
  };
}

function userRow(overrides: Partial<BotChatMessage> = {}): BotConversationViewRow {
  return {
    type: 'message',
    message: makeMessage(overrides),
  };
}

function failedAttempt(overrides: Partial<Attempt> = {}): Attempt {
  return {
    attemptId: 'att-live-1',
    inputId: 'in-live-1',
    state: 'failed',
    retryable: true,
    actionIds: ['act-retry-1'],
    failure: {
      causeCode: 'MODEL_LOAD_FAILED',
      diagnosticId: 'diag-1',
      durationMs: 1240,
      failureStage: 'model_call',
      retryable: true,
      userMessage: '模型暂时不可用',
      subject: { attemptId: 'att-live-1' },
    },
    ...overrides,
  } as Attempt;
}

function matterItem(overrides: Partial<Matter> = {}): Matter {
  return {
    matterId: 'm-1',
    number: 1,
    semanticCode: 'delivered',
    display: { zh: '#1 修复主聊上屏 · 已交付', en: '#1 Fix chat render · Delivered' },
    timeline: { status: 'acked', messageId: 'tl-1' },
    verification: { status: 'passed', deliveryValidity: 'valid', l1: 'passed', l2: 'passed', reasonCodes: [] },
    finalization: { status: 'completed', summary: '已交付' },
    actionIds: [],
    ...overrides,
  } as Matter;
}

function makeSnapshot(overrides: Partial<Snapshot> = {}): Snapshot {
  return {
    projectionVersion: 1,
    workspaceId: 'w',
    botId: 'bot',
    logicalConversationId: 'logical-L',
    snapshotSeq: 1,
    items: [],
    attempts: [],
    rail: [],
    actions: [],
    sourceWatermarks: [],
    ...overrides,
  } as Snapshot;
}

test('userRowAttemptKeys and attemptAnchorKeys match inputId, input-<id>, id, and messageId formats', () => {
  const row = userRow({ id: 'input-abc-123', inputId: 'abc-123' });
  const keys = userRowAttemptKeys(row);
  assert.ok(keys.includes('abc-123'));
  assert.ok(keys.includes('input-abc-123'));

  const attempt = failedAttempt({ inputId: 'abc-123', messageId: 'det-msg-9' });
  const aKeys = attemptAnchorKeys(attempt);
  assert.ok(aKeys.includes('abc-123'));
  assert.ok(aKeys.includes('input-abc-123'));
  assert.ok(aKeys.includes('det-msg-9'));
});

test('partitionAnchoredAttempts anchors live failures directly under their user_input row and never dumps unmatched historical failures at the bottom', () => {
  const rows: BotConversationViewRow[] = [
    userRow({ id: 'input-live-1', inputId: 'live-1', content: '测试失败' }),
    {
      type: 'message',
      message: makeMessage({ id: 'reply-latest', kind: 'agent_reply', role: 'assistant', content: '在的在的！' }),
    },
  ];
  const live = failedAttempt({ attemptId: 'att-1', inputId: 'live-1' });
  const olderUnloaded = failedAttempt({ attemptId: 'att-old-1', inputId: 'old-unloaded-99' });

  const { byRowId, unmatchedEmptyThread } = partitionAnchoredAttempts(rows, [olderUnloaded, live]);
  assert.deepEqual(byRowId.get('input-live-1')?.map(a => a.attemptId), ['att-1']);
  // Critical regression guard: unmatched attempts from older unloaded pages MUST NOT pile up at bottom.
  assert.deepEqual(unmatchedEmptyThread, []);
});

test('partitionAnchoredAttempts only falls back to unmatchedEmptyThread when no rows are loaded', () => {
  const live = failedAttempt({ attemptId: 'att-empty', inputId: 'in-empty' });
  const { byRowId, unmatchedEmptyThread } = partitionAnchoredAttempts([], [live]);
  assert.equal(byRowId.size, 0);
  assert.deepEqual(unmatchedEmptyThread.map(a => a.attemptId), ['att-empty']);
});

test('activeFailedAttempts keeps failed and effect_unknown attempts and excludes answered/cancelled/superseded', () => {
  const snapshot = makeSnapshot({
    attempts: [
      failedAttempt({ attemptId: 'a1', state: 'failed' }),
      failedAttempt({ attemptId: 'a2', state: 'effect_unknown', failure: undefined }),
      failedAttempt({ attemptId: 'a3', state: 'answered', failure: undefined }),
      failedAttempt({ attemptId: 'a4', state: 'cancelled', failure: undefined }),
      failedAttempt({ attemptId: 'a5', state: 'failed', supersededByAttemptId: 'a6' }),
    ],
  });
  assert.deepEqual(activeFailedAttempts(snapshot).map(a => a.attemptId), ['a1', 'a2']);
});

test('filterRowsForProjection deduplicates legacy agent_unavailable system_card against live anchored FailureCard', () => {
  const rows: BotConversationViewRow[] = [
    userRow({ id: 'input-live-1', inputId: 'live-1' }),
    {
      type: 'message',
      message: makeMessage({
        id: 'turn-host-failure-live-1',
        kind: 'system_card',
        role: 'system',
        content: '模型暂时不可用',
        replyTo: ['input-live-1'],
        cards: [{ kind: 'agent_unavailable' } as BotChatMessage['cards'][number]],
        meta: { attemptId: 'att-1' } as unknown as BotChatMessage['meta'],
      }),
    },
    // An unrelated historical turn-host-failure card with no live FailureCard stays in timeline!
    {
      type: 'message',
      message: makeMessage({
        id: 'turn-host-failure-hist-0',
        kind: 'system_card',
        role: 'system',
        content: '历史错误保留在原位',
        replyTo: ['input-hist-0'],
        cards: [{ kind: 'agent_unavailable' } as BotChatMessage['cards'][number]],
      }),
    },
  ];
  const snapshot = makeSnapshot({
    attempts: [failedAttempt({ attemptId: 'att-1', inputId: 'live-1' })],
  });
  const filtered = filterRowsForProjection(rows, snapshot);
  assert.deepEqual(
    filtered.map(r => (r.type === 'message' ? r.message.id : '')),
    ['input-live-1', 'turn-host-failure-hist-0'],
  );
});

test('filterRowsForProjection preserves acked main-chat replies in chronological order and never drops non-empty prose', () => {
  const rows: BotConversationViewRow[] = [
    userRow({ id: 'u-59', inputId: '59', content: '执行 #59 调研', createdAt: '2026-12-17T06:00:00Z' }),
    {
      type: 'reply',
      id: 'reply-59',
      replyTo: ['input-59'],
      aliases: ['msg-59'],
      messages: [makeMessage({ id: 'msg-59', kind: 'agent_reply', role: 'assistant', content: '## #59 汇报\n\n| 项 | 状态 |\n|---|---|\n| 迁移 | 通过 |' })],
      paragraphs: [{ id: 'msg-59', text: '## #59 汇报\n\n| 项 | 状态 |\n|---|---|\n| 迁移 | 通过 |' }],
      message: makeMessage({ id: 'msg-59', kind: 'agent_reply', role: 'assistant', content: '## #59 汇报\n\n| 项 | 状态 |\n|---|---|\n| 迁移 | 通过 |' }),
    },
    {
      // Empty placeholder for a no_reply matter should still be dropped
      type: 'message',
      message: makeMessage({ id: 'msg-silent-placeholder', kind: 'agent_reply', role: 'assistant', content: '' }),
    },
    {
      // Legacy empty matterVerification system_card is suppressed under projection
      type: 'message',
      message: makeMessage({
        id: 'legacy-verif-card',
        kind: 'system_card',
        role: 'assistant',
        content: '',
        cards: [{ cardId: 'c-v', kind: 'matter_verification', content: '', matterVerification: { matterId: 'm-59', number: 59, title: '#59', sessionId: 's-59', followUpEpoch: 1, resultRevision: '1', briefRevision: 1, noCodeChanges: false } }],
      }),
    },
    {
      // Non-empty agent_reply carrying a card must never be hidden
      type: 'message',
      message: makeMessage({
        id: 'reply-with-card',
        kind: 'agent_reply',
        role: 'assistant',
        content: '这是正式主聊回复正文',
        cards: [{ cardId: 'c-v2', kind: 'matter_verification', content: '', matterVerification: { matterId: 'm-59', number: 59, title: '#59', sessionId: 's-59', followUpEpoch: 1, resultRevision: '1', briefRevision: 1, noCodeChanges: false } }],
      }),
    },
  ];
  const snapshot = makeSnapshot({
    items: [
      matterItem({
        matterId: 'm-59',
        number: 59,
        resultId: 'res-59',
        semanticCode: 'verification_failed_delivered',
        timeline: { status: 'acked', messageId: 'msg-59' },
        finalization: { status: 'completed', summary: '## #59 汇报' },
      }),
      matterItem({
        matterId: 'm-silent',
        number: 60,
        resultId: 'res-60',
        semanticCode: 'no_reply',
        timeline: { status: 'none', messageId: 'msg-silent-placeholder' },
        finalization: { status: 'no_reply' },
      }),
    ],
  });
  const filtered = filterRowsForProjection(rows, snapshot);
  assert.deepEqual(
    filtered.map(r => (r.type === 'reply' ? r.id : r.type === 'message' ? r.message.id : r.id)),
    ['u-59', 'reply-59', 'reply-with-card'],
  );
});

test('selectBottomReceipts and partitionAnchoredReceipts keep acked reports out of bottom and anchor recovery/abnormal receipts chronologically', () => {
  const deliveredOffPage = matterItem({
    matterId: 'm-1',
    resultId: 'res-1',
    semanticCode: 'delivered',
    timeline: { status: 'acked', messageId: 'tl-offpage' },
    actionIds: ['act-reconcile-offpage'],
  });
  const cancelledNoResult = matterItem({
    matterId: 'm-2',
    semanticCode: 'cancelled',
    timeline: { status: 'none' },
  });
  const finalizationFailed = matterItem({
    matterId: 'm-3',
    resultId: 'res-3',
    semanticCode: 'finalization_failed',
    timeline: { status: 'none' },
    finalization: { status: 'failed', summary: '## 失败摘要' },
    actionIds: ['act-retry-fin'],
  });
  const deliveredInWindow = matterItem({
    matterId: 'm-4',
    resultId: 'res-4',
    semanticCode: 'verification_failed_delivered',
    timeline: { status: 'acked', messageId: 'tl-in-window' },
    actionIds: ['act-cand-4'],
  });
  const ackedInWindowNeedsReconcile = matterItem({
    matterId: 'm-5',
    resultId: 'res-5',
    semanticCode: 'reconcile',
    timeline: { status: 'acked', messageId: 'tl-reconcile' },
    actionIds: ['act-reconcile-5'],
  });
  const rows: BotConversationViewRow[] = [
    {
      type: 'message',
      message: makeMessage({ id: 'tl-in-window', kind: 'agent_reply', role: 'assistant', content: '已交付' }),
    },
    {
      type: 'message',
      message: makeMessage({ id: 'tl-reconcile', kind: 'agent_reply', role: 'assistant', content: '已汇报待对账' }),
    },
  ];
  const snapshot = makeSnapshot({
    items: [deliveredOffPage, cancelledNoResult, finalizationFailed, deliveredInWindow, ackedInWindowNeedsReconcile],
    actions: [
      { actionId: 'act-reconcile-offpage', kind: 'reconcile', target: 'res-1', version: 1, enabled: true, priority: 1, subject: { resultId: 'res-1' }, display: { zh: '核对', en: 'Reconcile' } },
      { actionId: 'act-retry-fin', kind: 'retry_finalization', target: 'res-3', version: 1, enabled: true, priority: 2, subject: { resultId: 'res-3' }, display: { zh: '重试收尾', en: 'Retry' } },
      { actionId: 'act-cand-4', kind: 'candidate_review', target: 'res-4', version: 1, enabled: true, priority: 3, subject: { resultId: 'res-4' }, display: { zh: '审阅候选', en: 'Review' } },
      { actionId: 'act-reconcile-5', kind: 'reconcile', target: 'res-5', version: 1, enabled: true, priority: 1, subject: { resultId: 'res-5' }, display: { zh: '核对', en: 'Reconcile' } },
    ],
  });
  // Only the un-acked finalization_failed item belongs in bottom receipts; acked items NEVER pile up at bottom.
  assert.deepEqual(selectBottomReceipts(snapshot, rows).map(m => m.matterId), ['m-3']);
  // Acked in-window item with explicit reconcile action anchors in-place under its reply row without duplicating summary.
  const partitioned = partitionAnchoredReceipts(rows, snapshot);
  assert.deepEqual(partitioned.byRowKey.get('tl-reconcile')?.map(e => [e.item.matterId, e.suppressSummary]), [['m-5', true]]);
  assert.equal(partitioned.byRowKey.get('tl-in-window'), undefined);
});

test('partitionAnchoredReceipts never places an old finalization_failed receipt below a newer user turn or active streaming reply', () => {
  const rows: BotConversationViewRow[] = [
    userRow({ id: 'u-59', inputId: '59', content: '跑 #59', createdAt: '2026-12-17T10:00:00Z' }),
    {
      type: 'message',
      message: makeMessage({ id: 'msg-59', kind: 'agent_reply', role: 'assistant', content: '旧汇报', createdAt: '2026-12-17T10:01:00Z' }),
    },
    userRow({ id: 'u-60', inputId: '60', content: '我修复了智障的交回问题', createdAt: '2026-12-17T10:05:00Z' }),
    {
      type: 'reply',
      id: 'reply-live-60',
      replyTo: ['input-60'],
      aliases: [],
      messages: [],
      paragraphs: [],
      activity: {
        workspaceId: 'w',
        conversationId: 'logical-L',
        turnId: 'turn-live-60',
        revision: 1,
        replyTo: ['input-60'],
        phase: 'thinking',
        startedAt: '2026-12-17T10:05:01Z',
        replyText: '',
        segments: [],
      },
    },
  ];
  const oldFailed = matterItem({
    matterId: 'm-58',
    number: 58,
    resultId: 'res-58',
    semanticCode: 'finalization_failed',
    timeline: { status: 'none' },
    finalization: { status: 'failed', summary: '旧收尾失败' },
    actionIds: ['act-retry-58'],
  });
  const offPageFailed = matterItem({
    matterId: 'm-10',
    number: 10,
    resultId: 'res-10',
    semanticCode: 'finalization_failed',
    timeline: { status: 'none' },
    finalization: { status: 'failed' },
    actionIds: ['act-retry-10'],
  });
  const snapshot = makeSnapshot({
    items: [oldFailed, offPageFailed],
    rail: [
      {
        eventId: 'result-res-10',
        source: 'matter',
        sortKey: Date.parse('2026-12-17T08:00:00Z'),
        resultId: 'res-10',
        semanticCode: 'finalization_failed',
        display: { zh: '#10 收尾失败', en: '#10 Failed' },
        actorLabel: '大皮',
        deepLink: 'm-10',
        pinned: true,
      },
    ],
  });
  const partitioned = partitionAnchoredReceipts(rows, snapshot);
  // Nothing may render below the active streaming thinking reply!
  assert.deepEqual(partitioned.bottom, []);
  // m-58 anchors above the newer user turn (under msg-59); off-page m-10 is suppressed from chat body.
  assert.deepEqual(partitioned.byRowKey.get('msg-59')?.map(e => e.item.matterId), ['m-58']);
  assert.equal(partitioned.byRowKey.get('input-60'), undefined);
  assert.equal(partitioned.byRowKey.get('reply-live-60'), undefined);
});

test('partitionQuietRail anchors folded events under their timeline row, hides off-page folded events, and keeps only unfolded events at bottom', () => {
  const rows: BotConversationViewRow[] = [
    {
      type: 'reply',
      id: 'reply-59',
      replyTo: ['input-59'],
      aliases: ['msg-59'],
      messages: [makeMessage({ id: 'msg-59', kind: 'agent_reply', role: 'assistant', content: '#59 汇报' })],
      paragraphs: [{ id: 'msg-59', text: '#59 汇报' }],
      message: makeMessage({ id: 'msg-59', kind: 'agent_reply', role: 'assistant', content: '#59 汇报' }),
    },
    userRow({ id: 'u-60', inputId: '60', content: '新问题' }),
  ];
  const snapshot = makeSnapshot({
    items: [
      matterItem({
        matterId: 'm-59',
        number: 59,
        resultId: 'res-59',
        timeline: { status: 'acked', messageId: 'msg-59' },
      }),
      matterItem({
        matterId: 'm-12',
        number: 12,
        resultId: 'res-12',
        timeline: { status: 'acked', messageId: 'msg-12-offpage' },
      }),
      matterItem({
        matterId: 'm-61',
        number: 61,
        resultId: 'res-61',
        semanticCode: 'no_reply',
        timeline: { status: 'none' },
        finalization: { status: 'no_reply' },
      }),
    ],
    rail: [
      {
        eventId: 'ev-59',
        source: 'matter',
        sortKey: 100,
        resultId: 'res-59',
        foldedIntoMessageId: 'msg-59',
        semanticCode: 'verification_failed_delivered',
        display: { zh: '#59 · 工作树有未提交改动，已汇报结果', en: '#59 · Uncommitted worktree changes, receipt delivered' },
        actorLabel: '大皮',
        deepLink: 'm-59',
        pinned: false,
      },
      {
        eventId: 'ev-12-offpage',
        source: 'matter',
        sortKey: 50,
        resultId: 'res-12',
        foldedIntoMessageId: 'msg-12-offpage',
        semanticCode: 'delivered',
        display: { zh: '#12 已汇报结果', en: '#12 Receipt delivered' },
        actorLabel: '大皮',
        deepLink: 'm-12',
        pinned: false,
      },
      {
        eventId: 'ev-61-unfolded',
        source: 'matter',
        sortKey: 120,
        resultId: 'res-61',
        semanticCode: 'no_reply',
        display: { zh: '#61 已完成，无需回复', en: '#61 Finished without a reply' },
        actorLabel: '大皮',
        deepLink: 'm-61',
        pinned: false,
      },
    ],
  });
  const rail = partitionQuietRail(rows, snapshot);
  assert.deepEqual(rail.foldedByRowKey.get('reply-59')?.map(e => e.eventId), ['ev-59']);
  assert.equal(rail.foldedByRowKey.size, 1);
  // Only the truly unfolded event stays in bottom ProjectionRail; off-page ev-12 does NOT leak!
  assert.deepEqual(rail.unfolded.map(e => e.eventId), ['ev-61-unfolded']);

  // When there are zero unfolded events, bottom rail is completely empty.
  const onlyFolded = partitionQuietRail(rows, makeSnapshot({
    items: snapshot.items.slice(0, 2),
    rail: snapshot.rail.slice(0, 2),
  }));
  assert.deepEqual(onlyFolded.unfolded, []);
  assert.deepEqual(onlyFolded.foldedByRowKey.get('reply-59')?.map(e => e.eventId), ['ev-59']);
});

test('projectionStatusLabel and projectionStatusTone expose honest L1 worktree facts and keep L2 rejections distinct without #N duplication', () => {
  // L1 blocked (no_code_changes / dirty_worktree) -> honest fact + warn tone, NEVER "核对未通过"
  const dirtyDelivered = {
    semanticCode: 'verification_failed_delivered',
    display: { zh: '#59 架构改版后旧任务迁移 · 工作树有未提交改动，已汇报结果', en: '#59 Migration · Uncommitted worktree changes, receipt delivered' },
    verification: { status: 'blocked', deliveryValidity: 'valid', l1: 'blocked', l2: null, reasonCodes: ['dirty_worktree'] },
  } as const;
  assert.equal(projectionStatusLabel(dirtyDelivered, 'zh'), '工作树有未提交改动，已汇报');
  assert.equal(projectionStatusLabel(dirtyDelivered, 'en'), 'Worktree has uncommitted changes, delivered');
  assert.equal(projectionStatusTone(dirtyDelivered), 'warn');

  const noCodeDelivered = {
    semanticCode: 'verification_failed_delivered',
    display: { zh: '#58 调研 · 本次未产生代码提交，已汇报结果', en: '#58 Audit · No code commit created, receipt delivered' },
    verification: { status: 'blocked', deliveryValidity: 'valid', l1: 'blocked', l2: null, reasonCodes: ['no_code_changes'] },
  } as const;
  assert.equal(projectionStatusLabel(noCodeDelivered, 'zh'), '本次未产生代码提交，已汇报');
  assert.equal(projectionStatusLabel(noCodeDelivered, 'en'), 'No code commit created, delivered');
  assert.equal(projectionStatusTone(noCodeDelivered), 'warn');

  const dirtyBlocked = {
    semanticCode: 'verification_blocked',
    display: { zh: '#59 托管检查 · 工作树有未提交改动', en: '#59 Managed check · Worktree has uncommitted changes' },
    verification: { status: 'blocked', deliveryValidity: 'incomplete', l1: 'blocked', l2: null, reasonCodes: ['dirty_worktree'] },
  } as const;
  assert.equal(projectionStatusLabel(dirtyBlocked, 'zh'), '工作树有未提交改动');
  assert.equal(projectionStatusLabel(dirtyBlocked, 'en'), 'Worktree has uncommitted changes');
  assert.equal(projectionStatusTone(dirtyBlocked), 'warn');

  // L1 blocked with invalid_report keeps danger tone
  const invalidReport = {
    semanticCode: 'verification_failed_delivered',
    display: { zh: '#58 报告 · 报告未完整保存，已汇报结果', en: '#58 Report · Report missing or incomplete, receipt delivered' },
    verification: { status: 'blocked', deliveryValidity: 'incomplete', l1: 'blocked', l2: null, reasonCodes: ['invalid_report'] },
  } as const;
  assert.equal(projectionStatusLabel(invalidReport, 'zh'), '报告未完整保存，已汇报');
  assert.equal(projectionStatusTone(invalidReport), 'danger');

  // Genuine L2 rejection keeps "核对未通过"
  const l2RejectedDelivered = {
    semanticCode: 'verification_failed_delivered',
    display: { zh: '#58 review · 核对未通过，已汇报结果', en: '#58 review · Verification failed, receipt delivered' },
    verification: { status: 'rejected', deliveryValidity: 'valid', l1: 'passed', l2: 'rejected', reasonCodes: [] },
  } as const;
  assert.equal(projectionStatusLabel(l2RejectedDelivered, 'zh'), '核对未通过，已汇报');
  assert.equal(projectionStatusTone(l2RejectedDelivered), undefined);

  // Partial item without verification strips #N title prefix from backend display cleanly
  assert.equal(
    projectionStatusLabel(
      { semanticCode: 'verification_failed_delivered', display: { zh: '#59 架构改版 · 工作树有未提交改动，已汇报结果', en: '#59 Migration · Uncommitted worktree changes, receipt delivered' } },
      'zh',
    ),
    '工作树有未提交改动，已汇报结果',
  );
  assert.equal(
    projectionStatusLabel(
      { semanticCode: 'delivered', display: { zh: '#12 修复聊天滚动 · 已交付', en: '#12 Fix scroll · Delivered' } },
      'zh',
    ),
    '已交付',
  );
  assert.equal(
    projectionStatusLabel(
      { semanticCode: 'delivered', display: { zh: '#12 修复聊天滚动 · 已交付', en: '#12 Fix scroll · Delivered' } },
      'en',
    ),
    'Delivered',
  );
});

test('filterRowsForProjection drops empty system_card notice shells even without a projection snapshot', () => {
  const rows: BotConversationViewRow[] = [
    userRow({ id: 'u-1', inputId: 'in-1' }),
    {
      // Persisted seq 17482 style internal activity/notice decoded as empty system_card
      type: 'message',
      message: makeMessage({
        id: 'notice-17482',
        kind: 'system_card',
        role: 'assistant',
        content: '',
        cards: [],
      }),
    },
    {
      // Actionless answered decision_gate shell with empty content
      type: 'message',
      message: makeMessage({
        id: 'gate-answered-shell',
        kind: 'system_card',
        role: 'assistant',
        content: '   ',
        cards: [{ cardId: 'gate-answered-shell', kind: 'decision_gate', content: '', actions: [] }],
      }),
    },
    {
      // Real visible system_card with content must be preserved
      type: 'message',
      message: makeMessage({
        id: 'real-notice',
        kind: 'system_card',
        role: 'assistant',
        content: '本机模型配置暂被占用，消息已保存。',
        cards: [],
      }),
    },
    {
      // Real actionable decision_gate must be preserved
      type: 'message',
      message: makeMessage({
        id: 'real-gate',
        kind: 'system_card',
        role: 'assistant',
        content: '',
        cards: [{
          cardId: 'real-gate',
          kind: 'decision_gate',
          content: '',
          actions: [{ id: 'open_matter', payload: { workspaceId: 'ws-1', matterId: 'm-1', gateId: 'g-1' } }],
        }],
      }),
    },
  ];
  const withoutSnapshot = filterRowsForProjection(rows, undefined);
  assert.deepEqual(
    withoutSnapshot.map(r => (r.type === 'message' ? r.message.id : '')),
    ['u-1', 'real-notice', 'real-gate'],
  );
  const withSnapshot = filterRowsForProjection(rows, makeSnapshot({}));
  assert.deepEqual(
    withSnapshot.map(r => (r.type === 'message' ? r.message.id : '')),
    ['u-1', 'real-notice', 'real-gate'],
  );
});
