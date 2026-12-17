import assert from 'node:assert/strict';
import test from 'node:test';
import type {
  MatterProjectionV2 as Matter,
  ReadProjectionV1Response as Snapshot,
  TurnAttemptProjection as Attempt,
} from '@peer-agent/protocol';
import type { BotConversationViewRow } from './botReplyContinuity';
import type { BotChatMessage } from './botConversationState';
import * as anchoring from './projectionAnchoring.ts';
import {
  activeFailedAttempts,
  attemptAnchorKeys,
  filterRowsForProjection,
  isUnackedExceptionMatter,
  partitionAnchoredAttempts,
  partitionAnchoredExceptionReceipts,
  userRowAttemptKeys,
} from './projectionAnchoring.ts';
import { selectActiveRailEvents } from './quietFeedGrouping.ts';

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
    presentation: {
      phase: 'done',
      tone: 'good',
      badgeLabel: { zh: '已完成', en: 'Done' },
      attentionFlags: [],
      actions: [],
    },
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

test('ADR 164 Wave B deleted projectionStatusLabel and selectBottomReceipts from projectionAnchoring', () => {
  assert.equal('projectionStatusLabel' in anchoring, false);
  assert.equal('selectBottomReceipts' in anchoring, false);
});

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

test('partitionAnchoredAttempts suppresses older non-retryable failed attempts overtaken by newer user messages', () => {
  const rows: BotConversationViewRow[] = [
    userRow({ id: 'input-old', inputId: 'old-1', content: '旧问题' }),
    userRow({ id: 'input-new', inputId: 'new-1', content: '新问题' }),
  ];
  const staleNonRetryable = failedAttempt({ attemptId: 'att-old', inputId: 'old-1', retryable: false });
  const retryableOld = failedAttempt({ attemptId: 'att-retry', inputId: 'old-1', retryable: true });
  const { byRowId } = partitionAnchoredAttempts(rows, [staleNonRetryable, retryableOld]);
  assert.deepEqual(byRowId.get('input-old')?.map(a => a.attemptId), ['att-retry']);
});

test('partitionAnchoredAttempts only falls back to unmatchedEmptyThread when no rows are loaded', () => {
  const live = failedAttempt({ attemptId: 'att-empty', inputId: 'in-empty' });
  const { byRowId, unmatchedEmptyThread } = partitionAnchoredAttempts([], [live]);
  assert.equal(byRowId.size, 0);
  assert.deepEqual(unmatchedEmptyThread.map(a => a.attemptId), ['att-empty']);
});

test('activeFailedAttempts keeps failed and effect_unknown attempts and excludes answered/cancelled/superseded/archive', () => {
  const snapshot = makeSnapshot({
    attempts: [
      failedAttempt({ attemptId: 'a1', state: 'failed' }),
      failedAttempt({ attemptId: 'a2', state: 'effect_unknown', failure: undefined }),
      failedAttempt({ attemptId: 'a3', state: 'answered', failure: undefined }),
      failedAttempt({ attemptId: 'a4', state: 'cancelled', failure: undefined }),
      failedAttempt({ attemptId: 'a5', state: 'failed', supersededByAttemptId: 'a6' }),
      failedAttempt({ attemptId: 'archive:old', state: 'failed', retryable: false }),
    ],
  });
  assert.deepEqual(activeFailedAttempts(snapshot).map(a => a.attemptId), ['a1', 'a2']);
});

test('filterRowsForProjection keeps acked natural ContinuousReply rows permanently in-place (never strips or replaces)', () => {
  const ackedReply: BotConversationViewRow = {
    type: 'reply',
    id: 'tl-59',
    messages: [makeMessage({ id: 'tl-59', kind: 'agent_reply', role: 'assistant', content: '## #59 磁盘清理报告\n\n已清理 3.2 GB。' })],
    paragraphs: [{ id: 'tl-59', text: '## #59 磁盘清理报告\n\n已清理 3.2 GB。', message: makeMessage({ id: 'tl-59', kind: 'agent_reply', role: 'assistant' }) }],
    replyTo: ['u-59'],
    sources: [],
    marks: [],
    dispositions: [],
    quoteRefs: [],
    rounds: [],
    proactive: false,
    createdAt: '2026-12-17T06:01:00Z',
    message: makeMessage({ id: 'tl-59', kind: 'agent_reply', role: 'assistant', content: '## #59 磁盘清理报告\n\n已清理 3.2 GB。' }),
  } as unknown as BotConversationViewRow;
  const rows: BotConversationViewRow[] = [
    userRow({ id: 'u-59', inputId: 'in-59', content: '帮我清理磁盘' }),
    ackedReply,
    userRow({ id: 'u-60', inputId: 'in-60', content: '再看下内存占用' }),
  ];
  const snapshot = makeSnapshot({
    items: [
      matterItem({
        matterId: 'm-59',
        number: 59,
        resultId: 'res-59',
        timeline: { status: 'acked', messageId: 'tl-59' },
        actionIds: ['act-merge-59'],
      }),
    ],
  });
  const filtered = filterRowsForProjection(rows, snapshot);
  assert.equal(filtered.length, 3);
  assert.equal(filtered[1], ackedReply);
  assert.equal(isUnackedExceptionMatter(snapshot.items[0]), false);
  const receipts = partitionAnchoredExceptionReceipts(filtered, snapshot);
  assert.equal(receipts.afterRowId.size, 0);
  assert.equal(receipts.beforeFirstRow.length, 0);
  assert.equal(receipts.trailing.length, 0);
});

test('partitionAnchoredExceptionReceipts renders only unacked exceptions and never pins them below a live foreground turn', () => {
  const streamingReply = {
    type: 'reply',
    id: 'reply-live',
    messages: [makeMessage({ id: 'reply-live', kind: 'agent_reply', role: 'assistant', content: '正在查看内存…' })],
    paragraphs: [{ id: 'reply-live', text: '正在查看内存…' }],
    replyTo: ['u-60'],
    activity: { status: 'running', phase: 'thinking' },
    message: makeMessage({ id: 'reply-live', kind: 'agent_reply', role: 'assistant', content: '正在查看内存…' }),
  } as unknown as BotConversationViewRow;

  const rows: BotConversationViewRow[] = [
    userRow({ id: 'u-59', inputId: 'in-59', content: '任务 59' }),
    {
      type: 'message',
      message: makeMessage({ id: 'tl-59', kind: 'agent_reply', role: 'assistant', content: '#59 自然汇报' }),
    },
    userRow({ id: 'u-60', inputId: 'in-60', content: '最新提问' }),
    streamingReply,
  ];
  const acked59 = matterItem({
    matterId: 'm-59',
    resultId: 'res-59',
    timeline: { status: 'acked', messageId: 'tl-59' },
    actionIds: ['act-59'],
  });
  const unackedFailed = matterItem({
    matterId: 'm-err',
    resultId: 'res-err',
    timeline: { status: 'none' },
    finalization: { status: 'failed', summary: '### 收尾失败\n请重试' },
    actionIds: ['act-retry-fin'],
  });
  const snapshot = makeSnapshot({ items: [acked59, unackedFailed] });
  const partitioned = partitionAnchoredExceptionReceipts(rows, snapshot);
  // Acked #59 is excluded; unacked exception anchors BEFORE the live foreground turn (after tl-59), never trailing below streaming!
  assert.deepEqual(partitioned.trailing, []);
  assert.deepEqual(partitioned.afterRowId.get('tl-59')?.map(m => m.matterId), ['m-err']);
});

test('selectActiveRailEvents suppresses folded and Matter rail entries (eliminates permanent bottom Reported events button)', () => {
  const snapshot = makeSnapshot({
    items: [matterItem({ matterId: 'm-1', resultId: 'res-1', timeline: { status: 'acked', messageId: 'tl-1' } })],
    rail: [
      {
        eventId: 'ev-matter-folded',
        source: 'matter',
        resultId: 'res-1',
        foldedIntoMessageId: 'tl-1',
        sortKey: 100,
        semanticCode: 'delivered',
        display: { zh: '已交付', en: 'Delivered' },
        actorLabel: 'Peer',
        deepLink: 'matter:m-1',
        pinned: false,
      },
      {
        eventId: 'ev-active-bus',
        source: 'bot_bus',
        sortKey: 200,
        semanticCode: 'running',
        display: { zh: '协同等待中', en: 'Waiting on peer' },
        actorLabel: 'Ops',
        deepLink: 'bus:1',
        pinned: false,
      },
    ],
  });
  const active = selectActiveRailEvents(snapshot);
  assert.deepEqual(active.map(e => e.eventId), ['ev-active-bus']);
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

test('filterRowsForProjection drops empty system_card, resolved question, and closed_external handoff shells', () => {
  const rows: BotConversationViewRow[] = [
    userRow({ id: 'u-1', inputId: 'in-1' }),
    {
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
      type: 'message',
      message: makeMessage({
        id: 'resolved-question-shell',
        kind: 'system_card',
        role: 'assistant',
        content: '',
        cards: [{ cardId: 'q-1', kind: 'question', content: '已解决的问题', resolvedState: 'resolved', actions: [] }],
      }),
    },
    {
      type: 'message',
      message: makeMessage({
        id: 'closed-handoff-shell',
        kind: 'system_card',
        role: 'assistant',
        content: '',
        cards: [{
          cardId: 'h-1',
          kind: 'question',
          content: '',
          handoff: { status: 'closed_external', title: 'Old', actions: [] } as unknown as BotChatMessage['cards'][number]['handoff'],
        }],
      }),
    },
    {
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
