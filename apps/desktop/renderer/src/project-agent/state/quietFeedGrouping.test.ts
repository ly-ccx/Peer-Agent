import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import type { QuietTimelineItem, QuietTimelinePayload, LiveWaitItem, QuietFeedPage } from '@peer-agent/protocol';
import type { BotConversationViewRow } from './botReplyContinuity';
import {
  groupQuietTimeline,
  mergeQuietFeedPages,
  pickDigestIcons,
  quietDuration,
  sliceExpandedDigestItems,
  updateQuietFeed,
} from './quietFeedGrouping.ts';
const actor = { id: 'peer', displayName: 'Peer', kind: 'bot' };
const mail = {
  kind: 'cross_bot_mail',
  direction: 'inbound',
  messageId: 'm',
  deliveryId: 'd',
  subject: 'Hi',
  peerBot: actor,
  mailKind: 'request',
  deliveryState: 'ok',
} as const;
const turn = {
  kind: 'silent_turn',
  turnId: 't',
  turnKind: 'wake',
  causalMailId: 'm',
  summary: {
    durationMs: 0,
    triggerKind: 'wake',
    disposition: 'quiet_settled',
    schemaVersion: 1,
    triggerRefs: [],
    commandCount: 0,
    toolCount: 0,
    stepsPreview: [],
  },
} satisfies QuietTimelinePayload;
const item = (n: number, payload: QuietTimelinePayload = turn): QuietTimelineItem => ({
  id: String(n),
  payload,
  occurredAt: new Date(n).toISOString(),
  sortKey: { occurredAtMs: n, sourceRank: 20, sourceSeq: n, stableId: String(n) },
  inspectTarget: { kind: 'silent_turn', turnId: 't' },
});
const wait: LiveWaitItem = {
  waitId: 'w',
  provider: actor,
  status: 'armed',
  waitKind: 'pr',
  createdAt: '',
  version: 1,
  title: 'CI',
};
const group = (
  quietItems: QuietTimelineItem[],
  activeWaits: LiveWaitItem[] = [],
  rows: BotConversationViewRow[] = [],
) => groupQuietTimeline({ quietItems, activeWaits, rows });
test('merges by id and protocol order regardless of page permutations', () => {
  const items = Array.from({ length: 50 }, (_, i) => item(i));
  for (let n = 1; n < 50; n++)
    assert.deepEqual(mergeQuietFeedPages(items.slice(n).reverse(), items.slice(0, n + 1)), items);
  assert.deepEqual(mergeQuietFeedPages([item(1)], [item(1, mail)]), [item(1, mail)]);
});
test('lead pair accepts both mail ids and bus wake, no singleton digest', () => {
  for (const causalMailId of ['m', 'd', undefined]) {
    const pair = [
      item(1, mail),
      item(2, {
        ...turn,
        causalMailId,
        summary: { ...turn.summary, triggerKind: causalMailId ? 'wake' : 'bot_bus_mail' },
      }),
    ];
    assert.deepEqual(
      group(pair).map((s) => s.type),
      ['quiet_lead_pair'],
    );
    assert.equal(group([...pair, item(3)])[1]?.type, 'quiet_single');
    assert.equal(group([...pair, item(3), item(4)])[1]?.type, 'quiet_digest');
  }
  assert.equal(group([item(1, mail), item(2, { ...turn, causalMailId: 'other' })])[0]?.type, 'quiet_digest');
  assert.equal(group([item(1, { ...mail, direction: 'outbound' }), item(2)])[0]?.type, 'quiet_digest');
});
test('visible tie ranks, separator and atomic reply, stable tail', () => {
  const message = (n: number, kind = 'agent_reply') => ({ kind, createdAt: new Date(n).toISOString() });
  const rows = [
    { type: 'message', message: message(1, 'user_input') },
    { type: 'separator' },
    { type: 'reply', messages: [message(2), message(3)] },
  ] as BotConversationViewRow[];
  const segments = group(
    [1, 2, 3, 4, 5].map((n) => item(n)),
    [wait],
    rows,
  );
  assert.deepEqual(
    segments.map((s) => s.type),
    ['visible', 'quiet_digest', 'visible', 'visible', 'quiet_digest'],
  );
  const tail = segments.at(-1);
  assert.ok(
    tail?.type === 'quiet_digest' && tail.id === 'digest:4' && tail.isTail && tail.activeWaits.length === 1,
  );
  assert.deepEqual(group([item(4), item(5), item(6)])[0], {
    ...group([item(4), item(5), item(6)])[0],
    id: tail.id,
  });
});
test('live wait pins alone or after singleton and migrates to archive', () => {
  assert.equal(group([], [wait])[0]?.type, 'quiet_live_waits');
  assert.equal(group([item(1)], [wait])[1]?.type, 'quiet_live_waits');
  for (const status of ['expired', 'cancelled', 'fired']) assert.deepEqual(group([], [{ ...wait, status }]), []);
  const archived = item(2, { ...wait, kind: 'event_wait_settled', finalStatus: 'fired' });
  const page: QuietFeedPage = {
    items: [item(1)],
    activeWaits: [wait],
    schemaVersion: 1,
    feedVersion: 'v',
    truncated: false,
    degradedSources: [],
  };
  const result = { quietFeedStatus: 'full', quietFeed: { ...page, items: [archived], activeWaits: [] } };
  assert.equal(updateQuietFeed(page, { quietFeedStatus: 'unchanged' }, false), page);
  assert.equal(updateQuietFeed(page, result, true)?.activeWaits, page.activeWaits);
  const next = updateQuietFeed(page, result, false)!;
  assert.equal(next.activeWaits.length, 0);
  assert.equal(group(next.items, next.activeWaits)[0]?.type, 'quiet_digest');
});
test('icon recency, deduplication, ordering, burst boundary and unknown duration', () => {
  const hand = item(1, {
    kind: 'worker_handoff',
    executor: actor,
    targetTitle: '',
    action: '',
    instructionPreview: '',
  });
  const settled = item(2, { ...wait, kind: 'event_wait_settled', finalStatus: 'fired' });
  assert.deepEqual(pickDigestIcons([hand, settled, item(3, mail), item(4, mail)]), [hand, item(4, mail), settled]);
  const items = Array.from({ length: 200 }, (_, n) => item(n));
  assert.equal(sliceExpandedDigestItems(items.slice(0, 30), false).hiddenCount, 0);
  assert.deepEqual(sliceExpandedDigestItems(items, false), {
    head: items.slice(0, 3),
    hiddenCount: 177,
    tail: items.slice(-20),
  });
  assert.equal(sliceExpandedDigestItems(items, true).head.length, 200);
  assert.deepEqual(
    [0, 1, 999, 25000, 61000].map((n) => quietDuration(n, createI18n('en-US'))),
    ['Handled quietly', 'Worked for <1s', 'Worked for <1s', 'Worked for 25s', 'Worked for 1m 1s'],
  );
});

test('review milestones remain visible between collapsed digests without displacing live waits', () => {
  const review = item(3, { kind: 'worker_delivery', matterId: 'm', matterNumber: 56, targetTitle: '交付',
    outcome: 'succeeded', summary: '确认', executor: actor, reviewPhase: 'awaiting_confirmation', replyMessageId: 'reply' });
  const segments = group([item(1), item(2), review, item(4), item(5)], [wait]);
  assert.deepEqual(segments.map(segment => segment.type), ['quiet_digest', 'quiet_single', 'quiet_digest']);
  assert.equal(segments[1]?.type === 'quiet_single' && segments[1].item.id, '3');
  assert.equal(segments[2]?.type === 'quiet_digest' && segments[2].activeWaits[0], wait);
});

test('a late verified reply enriches only its matching host card and retains progress', async () => {
  const { withVerificationReplies } = await import('./quietFeedGrouping.ts');
  const row = { type: 'message', message: { kind: 'system_card', createdAt: new Date(5).toISOString(),
    cards: [{ cardId: 'notice', matterVerification: { sessionId: 's', matterId: 'm' } }] } } as unknown as BotConversationViewRow;
  const reply = item(4, { kind: 'worker_delivery', sessionId: 's', matterId: 'm', outcome: 'failed',
    executor: actor, targetTitle: 'Review', summary: 'Check reports', replyMessageId: 'reply', verificationReceiptId: 'notice' });
  const rows = withVerificationReplies([row], [reply]);
  assert.notEqual(rows[0], row);
  assert.deepEqual(group([item(1), reply], [], [...rows]).map(s => s.type), ['quiet_single', 'visible']);
  assert.equal(withVerificationReplies([row], [{ ...reply, payload: { ...reply.payload, verificationReceiptId: 'old' } as QuietTimelinePayload }])[0], row);
  assert.equal(group([reply], [], [row]).length, 2);
});
