import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  compareQuietFeedSortKeys, parseInlineEntityHref, safeWaitExternalUrl,
  QUIET_FEED_RANK, QUIET_FEED_SCHEMA_VERSION,
  type QuietFeedPage, type QuietItemDetail, type QuietFeedSortKey, type QuietTimelinePayload,
} from './quiet-feed.ts';

// Require every key (including optional ones) in each golden union member.
type Shape<T extends { kind: string }> = {
  [K in T['kind']]: Record<keyof Extract<T, { kind: K }>, true>
};
const worker = { matterId: true, matterNumber: true, sessionId: true, executor: true, targetTitle: true } as const;
const payloadFields: Shape<QuietTimelinePayload> = {
  cross_bot_mail: { kind: true, direction: true, messageId: true, deliveryId: true, peerBot: true, subject: true,
    preview: true, mailKind: true, correlationId: true, deliveryState: true },
  silent_turn: { kind: true, turnId: true, turnKind: true, summary: true, causalMailId: true },
  worker_handoff: { ...worker, kind: true, instructionPreview: true, action: true },
  worker_status: { ...worker, kind: true, statusText: true, phase: true },
  worker_delivery: { ...worker, kind: true, outcome: true, summary: true, prNumber: true, reviewPhase: true, replyMessageId: true, verificationReceiptId: true },
  event_wait_settled: { kind: true, waitId: true, provider: true, waitKind: true, title: true,
    finalStatus: true, outcomeSummary: true, matterId: true, externalUrl: true },
  coordination_event: { kind: true, eventKind: true, actor: true, title: true, detail: true, matterId: true },
};
const detailFields: Shape<QuietItemDetail> = {
  silent_turn: { kind: true, turnId: true, traceRef: true, summary: true },
  cross_bot_mail: { kind: true, messageId: true, deliveryId: true, sender: true, correlationId: true, deliveryState: true, subject: true, body: true },
  matter: { kind: true, matterId: true, title: true, status: true, summary: true },
  work_session: { kind: true, sessionId: true, title: true, status: true, summary: true },
  event_wait: { kind: true, waitId: true, waitKind: true, createdAt: true, deadlineAt: true, externalUrl: true, title: true, status: true, summary: true },
};
const fixture = JSON.parse(readFileSync(new URL('../contracts/native-cli/quiet-feed.json', import.meta.url), 'utf8'));

test('quiet feed v1 shared wire contract and full union coverage', () => {
  const page: QuietFeedPage = fixture.page;
  const details: QuietItemDetail[] = fixture.details;
  assert.deepEqual(JSON.parse(JSON.stringify({ page, details })), { page, details });
  assert.equal(page.schemaVersion, QUIET_FEED_SCHEMA_VERSION);
  assert.equal(page.activeWaits[0].status, 'armed');
  assert.deepEqual(page.items.map(i => i.payload.kind), Object.keys(payloadFields));
  assert.deepEqual(details.map(d => d.kind), Object.keys(detailFields));
  for (const { payload } of page.items) {
    assert.deepEqual(Object.keys(payload).sort(), Object.keys(payloadFields[payload.kind]).sort());
  }
  for (const detail of details) {
    assert.deepEqual(Object.keys(detail).sort(), Object.keys(detailFields[detail.kind]).sort());
  }
});

test('quiet feed sort order and URL admission agree with Rust', () => {
  assert.deepEqual(Object.values(QUIET_FEED_RANK), [10, 20, 30, 40, 50, 60, 70, 80]);
  const keys: QuietFeedSortKey[] = fixture.keys;
  assert.deepEqual([...keys].reverse().sort(compareQuietFeedSortKeys), keys);
  for (const [href, ok] of fixture.hrefs) {
    const [kind, id] = href.split(':');
    assert.deepEqual(parseInlineEntityHref(href), ok ? { kind, id } : undefined);
  }
  for (const [kind, url, ok] of fixture.urls) assert.equal(safeWaitExternalUrl(kind, url), ok ? url : undefined);
});
