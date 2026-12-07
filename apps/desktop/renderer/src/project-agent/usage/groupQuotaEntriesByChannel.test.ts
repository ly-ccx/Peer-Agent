import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import type { LlmProviderConfigView, UnifiedUsageSnapshot } from '@peer-agent/protocol';
import {
  groupQuotaEntriesByChannel, presentQuotaChannel, stripChannelPrefix,
} from './groupQuotaEntriesByChannel.ts';
import type { ChannelUsage } from './usageQuotaModel.ts';

const now = Date.parse('2026-12-07T00:00:00.000Z');
const emptyLayer = { status: 'unavailable', freshness: 'unavailable' } as const;
const zh = createI18n('zh-CN').t;

function hours(value: number): string {
  return new Date(now + value * 60 * 60 * 1000).toISOString();
}

function snapshot(windows: readonly object[], l4: UnifiedUsageSnapshot['l4'] = emptyLayer): UnifiedUsageSnapshot {
  return {
    schemaVersion: 1, observedAt: '2026-12-07T00:00:00.000Z', account: null,
    l1: emptyLayer, l2: [], interruptions: [],
    l3: (windows.length ? { status: 'observed', windows } : emptyLayer) as UnifiedUsageSnapshot['l3'],
    l4,
  };
}

function channel(groupId: string, name: string, usage: UnifiedUsageSnapshot, extra: Partial<LlmProviderConfigView> = {}): ChannelUsage {
  return {
    groupId,
    provider: { id: groupId, name, channelId: groupId, ...extra } as LlmProviderConfigView,
    snapshot: usage,
  };
}

function windowRow(name: string, remainingPercent: number, resetAt?: string) {
  return { window: { window: name, remainingPercent, resetsAt: resetAt } };
}

test('OpenCode Go time windows collapse to one card at the minimum remaining percent', () => {
  const card = groupQuotaEntriesByChannel([channel('opencode-go', 'OpenCode Go', snapshot([
    windowRow('5h', 100, hours(5)),
    windowRow('weekly', 80, hours(20)),
    windowRow('monthly', 90, hours(200)),
  ]))], { now }).cards[0];
  assert.ok(card);
  assert.equal(card.subItems.filter(item => item.kind === 'window').length, 3);
  assert.equal(card.metric.kind === 'percent' && card.metric.value, 80);
  assert.equal(card.tone, 'ok');
  const view = presentQuotaChannel(card, zh, 'zh-CN', now);
  assert.deepEqual(view.rows.map(row => row.label), ['5h 窗口', '每周窗口', '每月窗口']);
  assert.equal(view.metricText, '80%');
  assert.equal(view.summary, '额度充足 · 3 个窗口均健康');
});

test('full OpenCode windows use the full-window summary', () => {
  const card = groupQuotaEntriesByChannel([channel('opencode-go', 'OpenCode Go', snapshot([
    windowRow('5h', 100, hours(5)), windowRow('weekly', 100, hours(48)), windowRow('monthly', 100, hours(400)),
  ]))], { now }).cards[0]!;
  assert.equal(presentQuotaChannel(card, zh, 'zh-CN', now).summary, '额度充足 · 3 个周期窗口满额');
});

test('GLM pools collapse to one card and drop the repeated channel prefix', () => {
  const name = 'GLM Coding Plan (国区)';
  const card = groupQuotaEntriesByChannel([channel('glm', name, snapshot([
    windowRow(`${name} · glm-5`, 85, hours(3.5)),
    windowRow(`${name} · MCP / 扩展池`, 87, hours(3.5)),
  ]))], { now }).cards[0]!;
  const view = presentQuotaChannel(card, zh, 'zh-CN', now);
  assert.equal(card.metric.kind === 'percent' && card.metric.value, 85);
  assert.deepEqual(view.rows.map(row => row.label), ['glm-5', 'MCP / 扩展池']);
  assert.equal(view.rows.some(row => row.label.includes(`${name} ·`) || row.label.endsWith('...')), false);
  assert.equal(view.summary, '额度充足 · 2 个子池均健康');
  assert.equal(stripChannelPrefix(name, `${name} · glm-5`), 'glm-5');
});

test('Codex keeps each window reset and sorts the exhausted channel first', () => {
  const weeklyReset = hours(24 * 2 + 20);
  const cards = groupQuotaEntriesByChannel([
    channel('opencode-go', 'OpenCode Go', snapshot([windowRow('5h', 100, hours(5))])),
    channel('codex', 'Codex', snapshot([
      windowRow('5h', 0, hours(2 + 14 / 60)),
      windowRow('weekly', 38, weeklyReset),
    ]), { channelId: 'codex', authMethod: 'oauth_chatgpt' }),
  ], { now }).cards;
  assert.equal(cards[0]?.name, 'Codex');
  assert.equal(cards[0]?.metric.kind === 'percent' && cards[0].metric.value, 0);
  assert.equal(cards[0]?.tone, 'danger');
  const five = cards[0]?.subItems.find(item => item.labelKey === 'fiveHours');
  const week = cards[0]?.subItems.find(item => item.labelKey === 'weekly');
  assert.equal(five?.bottleneck, true);
  assert.equal(five?.resetAt, hours(2 + 14 / 60));
  assert.equal(week?.resetAt, weeklyReset);
  assert.notEqual(five?.resetAt, week?.resetAt);
  const view = presentQuotaChannel(cards[0]!, zh, 'zh-CN', now);
  assert.equal(view.summary, '受限于 5h 窗口 · 2h 14m 后恢复');
  assert.equal(view.rows.find(row => row.label === '5h 窗口')?.resetText, '2h 14m');
  assert.equal(view.rows.find(row => row.label === '每周窗口')?.resetText, '2d 20h');
});

test('a 5h window does not display a reset copied from the weekly window', () => {
  const copied = hours(24 * 7);
  const card = groupQuotaEntriesByChannel([channel('codex', 'Codex', snapshot([
    windowRow('5h', 0, copied),
    windowRow('weekly', 38, copied),
  ]), { channelId: 'codex' })], { now }).cards[0]!;
  const five = card.subItems.find(item => item.labelKey === 'fiveHours');
  const week = card.subItems.find(item => item.labelKey === 'weekly');
  assert.equal(five?.resetAt, undefined);
  assert.equal(week?.resetAt, copied);
  assert.equal(presentQuotaChannel(card, zh, 'zh-CN', now).summary, '受限于 5h 窗口 · 额度已耗尽');
});

test('a balance channel shows the primary amount and its sub-items', () => {
  const card = groupQuotaEntriesByChannel([channel('deepseek', 'API 余额服务商', snapshot([], {
    status: 'observed',
    budget: { localBudget: {
      estimatedSpendUsd: '10', effectiveLimitUsd: '50', percentUsed: 18, coverage: 'complete',
    } },
    vendor: { status: 'observed', balances: [{ currency: 'CNY', total: '764.46' }] },
  } as unknown as UnifiedUsageSnapshot['l4']))], { now }).cards[0]!;
  const view = presentQuotaChannel(card, zh, 'zh-CN', now);
  assert.equal(view.metricText, '¥764.46');
  assert.equal(view.metricLabel, '可用余额');
  assert.equal(view.summary, '余额充足 · 剩余 ¥764.46');
  assert.equal(view.rows.some(row => row.valueText === '¥764.46'), true);
  assert.equal(view.rows.some(row => row.label === '月度预算'), true);
});

test('overview preview keeps the bottleneck when a channel has more than four sub-items', () => {
  const rows = ['pool-a', 'pool-b', 'pool-c', 'pool-d', 'pool-e'].map((name, index) => windowRow(name, index === 4 ? 0 : 90 - index));
  const card = groupQuotaEntriesByChannel([channel('wide', 'Wide', snapshot(rows))], { now }).cards[0]!;
  assert.equal(card.subItems.length, 5);
  assert.equal(card.preview.length, 3);
  assert.equal(card.hiddenCount, 2);
  assert.equal(card.preview.some(item => item.bottleneck && item.remainingPct === 0), true);
  const overview = presentQuotaChannel(card, zh, 'zh-CN', now, false);
  const drilled = presentQuotaChannel(card, zh, 'zh-CN', now, true);
  assert.equal(overview.rows.length, 3);
  assert.equal(overview.hiddenCount, 2);
  assert.equal(drilled.rows.length, 5);
  assert.equal(drilled.hiddenCount, 0);
  assert.match(zh('projectAgent.usageQuota.moreWindows', { count: overview.hiddenCount }), /\+2/);
});

test('empty, loading, and refresh-failed projections degrade without inventing quotas', () => {
  assert.deepEqual(groupQuotaEntriesByChannel([]), { state: 'empty', cards: [] });
  assert.equal(groupQuotaEntriesByChannel([], { loading: true }).state, 'loading');
  assert.equal(groupQuotaEntriesByChannel([], { refreshFailed: true }).state, 'refresh_failed');
  const failed = groupQuotaEntriesByChannel([
    channel('codex', 'Codex', snapshot([windowRow('5h', 12, hours(1))]), { channelId: 'codex' }),
  ], { now, refreshFailed: true });
  assert.equal(failed.state, 'refresh_failed');
  assert.equal(failed.cards.length, 1);
  assert.equal(failed.cards[0]?.metric.kind === 'percent' && failed.cards[0].metric.value, 12);
  const pending = groupQuotaEntriesByChannel([channel('empty', 'Empty', snapshot([]))], { now });
  assert.deepEqual(pending, { state: 'empty', cards: [] });
});

test('warn and danger summaries follow the shortfall thresholds', () => {
  const warn = groupQuotaEntriesByChannel([channel('codex', 'Codex', snapshot([
    windowRow('5h', 22, hours(1)),
  ]), { channelId: 'codex' })], { now }).cards[0]!;
  assert.equal(warn.tone, 'warn');
  assert.equal(presentQuotaChannel(warn, zh, 'zh-CN', now).summary, '5h 窗口偏紧 · 剩余 22%');
  const danger = groupQuotaEntriesByChannel([channel('codex', 'Codex', snapshot([
    windowRow('5h', 9),
  ]), { channelId: 'codex' })], { now }).cards[0]!;
  assert.equal(danger.tone, 'danger');
  assert.equal(presentQuotaChannel(danger, zh, 'zh-CN', now).summary, '受限于 5h 窗口 · 额度已耗尽');
});
