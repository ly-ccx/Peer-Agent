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
  projectionStatusLabel,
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

test('selectBottomReceipts suppresses delivered/cancelled historical receipts while keeping actionable pre-ack or in-window acked receipts', () => {
  const deliveredOffPage = matterItem({
    matterId: 'm-1',
    resultId: 'res-1',
    semanticCode: 'delivered',
    timeline: { status: 'acked', messageId: 'tl-offpage' },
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
    finalization: { status: 'failed' },
    actionIds: ['act-retry-fin'],
  });
  const deliveredInWindow = matterItem({
    matterId: 'm-4',
    resultId: 'res-4',
    semanticCode: 'delivered',
    timeline: { status: 'acked', messageId: 'tl-in-window' },
  });
  const rows: BotConversationViewRow[] = [
    {
      type: 'message',
      message: makeMessage({ id: 'tl-in-window', kind: 'agent_reply', role: 'assistant', content: '已交付' }),
    },
  ];
  const snapshot = makeSnapshot({
    items: [deliveredOffPage, cancelledNoResult, finalizationFailed, deliveredInWindow],
  });
  const selected = selectBottomReceipts(snapshot, rows);
  assert.deepEqual(selected.map(m => m.matterId), ['m-3', 'm-4']);
});

test('projectionStatusLabel maps semantic codes cleanly without duplicating #N title prefix', () => {
  assert.equal(
    projectionStatusLabel(
      { semanticCode: 'verification_failed_delivered', display: { zh: '#58 review · 核对未通过，已汇报结果', en: '#58 review · Verification failed' } },
      'zh',
    ),
    '核对未通过，已汇报',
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
