import assert from 'node:assert/strict';
import test from 'node:test';
import type { CoordinationExchangeItem } from '@peer-agent/protocol';
import { createI18n } from '@peer-agent/i18n';
import { mergeCoordinationItems, validCoordinationPage } from './coordinationLogPages.ts';
import { formatDrawerSessionStatus, groupDrawerSessions, readDrawerSession } from '../state/drawerState.ts';
import { indexBotWork } from '../state/botWorkState.ts';
import { workPanelGroups } from '../state/botWorkPanelState.ts';
import { mergeTaskDetail } from '../state/taskDetailState.ts';

const item = (seq: string, summary = 'question'): CoordinationExchangeItem => ({
  seq, summary, itemId: seq, followUpEpoch: 1, sessionId: 'task', kind: 'question',
  actorRole: 'worker', occurredAt: '2026-11-30T12:00:00Z', relatedItemIds: [],
});

test('coordination pages order, deduplicate and validate distinct u64 decimal sequences exactly', () => {
  const newest = item('18446744073709551615');
  const overlap = item('9007199254740993');
  const earlier = item('9007199254740992');
  const page = { items: [newest, overlap], highWatermark: newest.seq };
  assert.ok(validCoordinationPage(page));
  const nextPage = mergeCoordinationItems(page.items, [earlier, item(overlap.seq, 'redacted')]);
  assert.deepEqual(nextPage.map(row => row.seq), [earlier.seq, overlap.seq, newest.seq]);
  assert.equal(nextPage[1]?.summary, 'redacted');
  assert.equal(validCoordinationPage({ ...page, items: [item('18446744073709551616')] }), false);
  assert.equal(validCoordinationPage({ ...page, items: [item('090')] }), false);
  assert.equal(validCoordinationPage({ ...page, highWatermark: overlap.seq }), false);
});

test('only the open coordination card moves the session to needs you and live projection clears stale detail', () => {
  const question = readDrawerSession({
    sessionId: 'question', status: 'waiting_agent', blockedReason: 'waiting_parent_agent',
    followUp: { inCurrentList: true, owner: 'bot', reason: 'technical_block' },
  })!;
  const handoff = readDrawerSession({ ...question, sessionId: 'handoff', blockedReason: 'parent_decision_pending_delivery' })!;
  const unrelated = readDrawerSession({ ...question, sessionId: 'technical', blockedReason: 'unrelated_technical_block' })!;
  const escalated = readDrawerSession({
    sessionId: 'handoff', status: 'waiting_user', followUp: { inCurrentList: true, owner: 'user', reason: 'human_request' },
    coordinationDecision: {
      kind: 'needs-you', requestId: 'request', revision: 2, question: 'Which output?', parentRationale: 'Two options',
      freeText: true, options: [{ actionKind: 'free_text', label: 'Add details' }, { actionKind: 'cancel', label: 'Cancel' }],
    },
  })!;
  assert.ok(escalated.coordinationDecision);
  const lanes = workPanelGroups(null, indexBotWork([question, handoff, unrelated], true));
  assert.deepEqual(lanes.needsYou, []);
  assert.deepEqual(lanes.doing.map(row => row.id), ['session:handoff', 'session:question', 'session:technical']);
  const groups = groupDrawerSessions([question, escalated]);
  assert.deepEqual(groups.needsYou, [escalated]);
  assert.deepEqual(groups.running, [question]);
  assert.equal(workPanelGroups(null, indexBotWork([escalated], true)).needsYou[0]?.lane, 'needsYou');
  assert.equal(mergeTaskDetail(handoff, escalated)?.coordinationDecision, undefined);
  assert.equal(formatDrawerSessionStatus(question, createI18n('zh-CN')), '协作助手已提问，等待主机器人回复');
  assert.equal(formatDrawerSessionStatus(question, createI18n('en-US'), undefined, true), "Main Bot is handling the sub-agent's question");
  const retry = readDrawerSession({ ...question, coordinationWakeFailure: { code: 'model_timeout', retryAtMs: 15000 } })!;
  assert.match(formatDrawerSessionStatus(retry, createI18n('zh-CN')), /model_timeout.*自动重试/);
  const failed = readDrawerSession({ ...handoff, coordinationWakeFailure: { code: 'model_timeout', retryAtMs: null } })!;
  assert.match(formatDrawerSessionStatus(failed, createI18n('zh-CN')), /model_timeout.*检查模型/);
  assert.equal(formatDrawerSessionStatus(handoff, createI18n('zh-CN')), '已收到你的决定，主机器人正在安排继续处理。');
});
