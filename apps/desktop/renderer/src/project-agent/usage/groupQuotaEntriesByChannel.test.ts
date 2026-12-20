import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import ts from 'typescript';
import { createI18n } from '@peer-agent/i18n';
import type { LlmProviderConfigView, UnifiedUsageSnapshot, UsageQuotaChannel, UsageQuotaWindow } from '@peer-agent/protocol';
import {
  formatResetCountdown, groupQuotaEntriesByChannel, presentQuotaChannel, refreshFailureText, stripChannelPrefix,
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
  assert.equal(view.summary, '额度充足 · 20小时后重置');
});

test('full OpenCode windows use the full-window summary', () => {
  const card = groupQuotaEntriesByChannel([channel('opencode-go', 'OpenCode Go', snapshot([
    windowRow('5h', 100, hours(5)), windowRow('weekly', 100, hours(48)), windowRow('monthly', 100, hours(400)),
  ]))], { now }).cards[0]!;
  assert.equal(presentQuotaChannel(card, zh, 'zh-CN', now).summary, '额度充足 · 5小时后重置');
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
  assert.equal(view.summary, '额度充足 · 3小时 30分钟后重置');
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
  assert.equal(view.summary, '受限于 5h 窗口 · 2小时 14分钟后重置');
  assert.equal(view.rows.find(row => row.label === '5h 窗口')?.resetText, '2小时 14分');
  assert.equal(view.rows.find(row => row.label === '每周窗口')?.resetText, '2天 20小时');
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
  assert.equal(card.preview.length, 4);
  assert.equal(card.hiddenCount, 1);
  assert.equal(card.preview.some(item => item.bottleneck && item.remainingPct === 0), true);
  const overview = presentQuotaChannel(card, zh, 'zh-CN', now, false);
  const drilled = presentQuotaChannel(card, zh, 'zh-CN', now, true);
  assert.equal(overview.rows.length, 4);
  assert.equal(overview.hiddenCount, 1);
  assert.equal(drilled.rows.length, 5);
  assert.equal(drilled.hiddenCount, 0);
  assert.match(zh('projectAgent.usageQuota.moreWindows', { count: overview.hiddenCount }), /\+1 更多窗口/);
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

function quotaWindow(partial: UsageQuotaWindow): UsageQuotaWindow {
  return { available: true, ...partial };
}

function quotaCard(groupId: string, name: string, entry: UsageQuotaChannel, extra: Partial<LlmProviderConfigView> = {}) {
  return channel(groupId, name, { ...snapshot([]), quotaChannels: [entry] }, extra);
}

test('formatResetCountdown writes Chinese sentences and compact English units', () => {
  assert.equal(formatResetCountdown(hours(30), now, 'zh-CN', 'full'), '1天 6小时后重置');
  assert.equal(formatResetCountdown(hours(4 + 57 / 60), now, 'zh-CN', 'full'), '4小时 57分钟后重置');
  assert.equal(formatResetCountdown(hours(28 / 60), now, 'zh-CN', 'full'), '28分钟后重置');
  assert.equal(formatResetCountdown(hours(30), now, 'zh-CN', 'compact'), '1天 6小时');
  assert.equal(formatResetCountdown(hours(4 + 57 / 60), now, 'zh-CN', 'compact'), '4小时 57分');
  assert.equal(formatResetCountdown(hours(40), now, 'en', 'full'), 'Resets in 1d 16h');
  assert.equal(formatResetCountdown(hours(4 + 57 / 60), now, 'en', 'compact'), '4h 57m');
});

test('quota channels name GLM and Grok windows and keep a healthy reset', () => {
  const glm = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('glm', 'GLM Coding Plan', {
    channelId: 'glm-coding-plan-cn', sourceKind: 'provider', planTier: 'Max', freshness: 'fresh',
    windows: [
      quotaWindow({ id: 'glm-0', kind: 'rolling_5h', remainingPercent: 72, resetsAt: hours(6) }),
      quotaWindow({ id: 'glm-1', kind: 'weekly', remainingPercent: 40, resetsAt: hours(24 * 6 + 1) }),
    ],
  })], { now }).cards[0]!, zh, 'zh-CN', now);
  assert.equal(glm.rows.map(row => row.label).join('|'), '5h 窗口|每周窗口');
  assert.match(glm.summary, /后重置/);
  assert.equal(groupQuotaEntriesByChannel([quotaCard('glm', 'GLM Coding Plan', {
    channelId: 'glm-coding-plan-cn', sourceKind: 'provider', planTier: 'Max', freshness: 'fresh',
    windows: [quotaWindow({ id: 'glm-0', kind: 'rolling_5h', remainingPercent: 72, resetsAt: hours(6) })],
  })], { now }).cards[0]?.planTier, 'Max');
  assert.doesNotMatch(glm.rows.map(row => row.label).join(' '), /glm-0|子池/);
  const grok = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('grok', 'Grok', {
    channelId: 'grok', sourceKind: 'provider', freshness: 'fresh',
    windows: [quotaWindow({ id: 'weekly', kind: 'weekly', label: 'weekly', remainingPercent: 64, resetsAt: hours(40) })],
  })], { now }).cards[0]!, zh, 'zh-CN', now);
  assert.equal(grok.rows[0]?.label, '每周窗口');
  assert.match(grok.summary, /额度充足 · .+后重置/);
});

test('ChatGPT credits soften a spent weekly window, and a spent window without credits stays red', () => {
  const withCredits = groupQuotaEntriesByChannel([quotaCard('chatgpt', 'ChatGPT 订阅', {
    channelId: 'openai', sourceKind: 'provider', planTier: 'Pro', freshness: 'fresh',
    credits: { hasCredits: true, unlimited: false, balance: 4739, resetTokensRemaining: 2 },
    windows: [quotaWindow({ id: 'weekly', kind: 'weekly', remainingPercent: 0, resetsAt: hours(30) })],
  }, { authMethod: 'oauth_chatgpt', channelId: 'openai' })]).cards[0]!;
  const view = presentQuotaChannel(withCredits, zh, 'zh-CN', now);
  assert.equal(withCredits.tone, 'warn');
  assert.equal(withCredits.planTier, 'Pro');
  assert.match(view.summary, /每周已用完 · 仍有 4,739 积分可用/);
  assert.match(view.summary, /后重置/);
  assert.equal(view.navSummary, '周已用完 · 4,739 积分');
  assert.equal(view.credits?.value, '4,739');
  assert.match(view.credits?.detail ?? '', /可重置速率限制 2 次/);
  const spent = groupQuotaEntriesByChannel([quotaCard('chatgpt', 'ChatGPT 订阅', {
    channelId: 'openai', sourceKind: 'provider', planTier: 'Pro', freshness: 'fresh',
    windows: [quotaWindow({ id: 'weekly', kind: 'weekly', remainingPercent: 0, resetsAt: hours(30) })],
  })]).cards[0]!;
  assert.equal(spent.tone, 'danger');
  assert.match(presentQuotaChannel(spent, zh, 'zh-CN', now).summary, /受限于 每周窗口/);
});

test('Cursor, Antigravity, and OpenCode Go keep every pool on the overview card', () => {
  const cursor = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('cursor', 'Cursor', {
    channelId: 'cursor', sourceKind: 'runtime', planTier: 'Ultra', freshness: 'fresh',
    windows: [
      quotaWindow({ id: 'cursor-models', kind: 'model_pool', label: 'Cursor Models', remainingPercent: 80, resetsAt: hours(10) }),
      quotaWindow({ id: 'other-models', kind: 'model_pool', label: 'Other Models', remainingPercent: 6, resetsAt: hours(10) }),
      quotaWindow({ id: '30d', kind: 'monthly', remainingPercent: 90, resetsAt: hours(200) }),
    ],
  })]).cards[0]!, zh, 'zh-CN', now);
  assert.equal(cursor.rows.map(row => row.label).join('|'), 'Cursor Models|Other Models|30 天');
  assert.equal(cursor.hiddenCount, 0);
  const anti = groupQuotaEntriesByChannel([quotaCard('anti', 'Antigravity', {
    channelId: 'antigravity', sourceKind: 'runtime', freshness: 'fresh',
    windows: ['Gemini 周', 'Gemini 5h', 'Claude/GPT 周', 'Claude/GPT 5h'].map((label, index) => quotaWindow({
      id: `bucket-${index}`, kind: 'model_pool', label, remainingPercent: 50 + index, resetsAt: hours(12),
    })),
  })]).cards[0]!;
  const antiView = presentQuotaChannel(anti, zh, 'zh-CN', now);
  assert.equal(anti.runtime, 'antigravity');
  assert.equal(anti.activitySource, 'antigravity');
  assert.equal(antiView.hiddenCount, 0);
  assert.equal(antiView.rows.length, 4);
  assert.deepEqual(antiView.rows.map(row => row.label), ['Gemini 周', 'Gemini 5h', 'Claude/GPT 周', 'Claude/GPT 5h']);
  const antiAcp = groupQuotaEntriesByChannel([quotaCard('anti-acp', 'Antigravity', {
    channelId: 'antigravity-acp', sourceKind: 'runtime', freshness: 'unavailable', refreshFailure: 'network_error', windows: [],
  })]).cards[0]!;
  assert.equal(antiAcp.runtime, 'antigravity');
  assert.equal(antiAcp.activitySource, 'antigravity');
  const open = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('go', 'OpenCode Go', {
    channelId: 'opencode-go', sourceKind: 'provider', freshness: 'fresh',
    windows: [
      quotaWindow({ id: '5h', kind: 'rolling_5h', remainingPercent: 91, resetsAt: hours(4) }),
      quotaWindow({ id: 'weekly', kind: 'weekly', remainingPercent: 70, resetsAt: hours(20) }),
      quotaWindow({ id: 'monthly', kind: 'monthly', remainingPercent: 88, resetsAt: hours(200) }),
    ],
  })]).cards[0]!, zh, 'zh-CN', now);
  assert.deepEqual(open.rows.map(row => row.label), ['5h 窗口', '每周窗口', '每月窗口']);
});

test('pure balances drop the duplicate row and keep an unlabeled currency honest', () => {
  const deepseek = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('deepseek', 'DeepSeek', {
    channelId: 'deepseek', sourceKind: 'provider', freshness: 'fresh', windows: [],
    balances: [{ currency: 'CNY', total: '764.46', paid: '700.00', granted: '64.46' }],
  })]).cards[0]!, zh, 'zh-CN', now);
  assert.equal(deepseek.metricText, '¥764.46');
  assert.match(deepseek.summary, /充值 ¥700\.00 · 赠送 ¥64\.46/);
  assert.equal(deepseek.rows.length, 0);
  const moonshot = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('moonshot', 'Moonshot', {
    channelId: 'moonshot', sourceKind: 'provider', freshness: 'fresh', windows: [],
    balances: [{ total: '12.50', currencyMissing: true }],
  })]).cards[0]!, zh, 'zh-CN', now);
  assert.equal(moonshot.summary, '币种未标注');
  assert.doesNotMatch(moonshot.metricText, /[¥$]/);
  assert.equal(moonshot.rows.length, 0);
});

test('stale cache stays visible and an unavailable engine leaves the active grid', () => {
  const stale = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('grok', 'Grok', {
    channelId: 'grok', sourceKind: 'provider', freshness: 'stale', refreshFailure: 'auth_expired',
    windows: [quotaWindow({ id: 'weekly', kind: 'weekly', remainingPercent: 64, resetsAt: hours(40) })],
  })]).cards[0]!, zh, 'zh-CN', now);
  assert.equal(stale.staleNote, '显示缓存 · 刷新失败');
  assert.equal(stale.staleTitle, '凭证已过期，请重新登录');
  const cachedCard = groupQuotaEntriesByChannel([quotaCard('go', 'OpenCode Go', {
    channelId: 'opencode-go', sourceKind: 'provider', freshness: 'stale',
    windows: [quotaWindow({ id: '5h', kind: 'rolling_5h', remainingPercent: 80, resetsAt: hours(4) })],
  })]).cards[0]!;
  const cached = presentQuotaChannel(cachedCard, zh, 'zh-CN', now);
  assert.equal(cached.staleNote, '显示缓存');
  assert.equal(cached.staleTitle, undefined);
  const cachedEn = presentQuotaChannel(cachedCard, createI18n('en').t, 'en', now);
  assert.equal(cachedEn.staleNote, 'Cached');
  assert.equal(cachedEn.staleTitle, undefined);
  const cards = groupQuotaEntriesByChannel([
    quotaCard('claude', 'Claude Code', {
      channelId: 'claude-code', sourceKind: 'runtime', freshness: 'unavailable', refreshFailure: 'not_logged_in', windows: [],
    }),
    quotaCard('grok', 'Grok', {
      channelId: 'grok', sourceKind: 'provider', freshness: 'fresh',
      windows: [quotaWindow({ id: 'weekly', kind: 'weekly', remainingPercent: 64, resetsAt: hours(40) })],
    }),
  ]).cards;
  assert.equal(cards.filter(card => card.freshness !== 'unavailable').length, 1);
  const offline = cards.find(card => card.channelId === 'claude-code');
  assert.equal(offline?.tone, 'muted');
  assert.equal(presentQuotaChannel(offline!, zh, 'zh-CN', now).navSummary, '未登录');
});

test('string windows from a dirty cache never render as empty shells', () => {
  const card = groupQuotaEntriesByChannel([quotaCard('glm', 'GLM Coding Plan', {
    channelId: 'glm-coding-plan-cn', sourceKind: 'provider', planTier: 'Max', freshness: 'fresh',
    windows: [
      '5h',
      quotaWindow({ id: 'weekly', kind: 'weekly', window: 'weekly', remainingPercent: 40, usedPercent: 60, resetsAt: hours(20) }),
      'monthly',
    ] as unknown as UsageQuotaChannel['windows'],
  })], { now }).cards[0]!;
  const view = presentQuotaChannel(card, zh, 'zh-CN', now);
  assert.deepEqual(view.rows.map(row => [row.label, row.valueText]), [['每周窗口', '40%']]);
  assert.equal(view.rows.some(row => row.label === '额度窗口' || row.valueText === '—'), false);
  assert.match(view.summary, /后重置/);
  const shells = groupQuotaEntriesByChannel([quotaCard('go', 'OpenCode Go', {
    channelId: 'opencode-go', sourceKind: 'provider', freshness: 'fresh',
    windows: ['5h', 'weekly', 'monthly'] as unknown as UsageQuotaChannel['windows'],
  })], { now }).cards[0]!;
  const empty = presentQuotaChannel(shells, zh, 'zh-CN', now);
  assert.equal(empty.rows.length, 0);
  assert.doesNotMatch(empty.summary, /额度窗口/);
});

test('flat vendor window objects keep their names, percents, and resets', () => {
  const card = groupQuotaEntriesByChannel([quotaCard('glm', 'GLM Coding Plan（国区）', {
    channelId: 'glm-coding-plan-cn', sourceKind: 'provider', planTier: 'Max', freshness: 'fresh',
    windows: [
      quotaWindow({ id: '5h', kind: 'rolling_5h', window: '5h', remainingPercent: 72, usedPercent: 28, resetsAt: hours(6) }),
      quotaWindow({ id: 'weekly', kind: 'weekly', window: 'weekly', remainingPercent: 40, usedPercent: 60, resetsAt: hours(24 * 6 + 1) }),
    ],
  })], { now }).cards[0]!;
  const glm = presentQuotaChannel(card, zh, 'zh-CN', now, true);
  assert.equal(card.planTier, 'Max');
  assert.deepEqual(glm.rows.map(row => [row.label, row.valueText]), [['5h 窗口', '72%'], ['每周窗口', '40%']]);
  assert.match(glm.summary, /后重置/);
  assert.equal(glm.rows.some(row => row.valueText === '—'), false);
  const go = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('go', 'OpenCode Go', {
    channelId: 'opencode-go', sourceKind: 'provider', freshness: 'fresh',
    windows: [
      quotaWindow({ id: '5h', kind: 'rolling_5h', window: '5h', remainingPercent: 91, usedPercent: 9, resetsAt: hours(4) }),
      quotaWindow({ id: 'weekly', kind: 'weekly', window: 'weekly', remainingPercent: 70, usedPercent: 30, resetsAt: hours(20) }),
      quotaWindow({ id: 'monthly', kind: 'monthly', window: 'monthly', remainingPercent: 88, usedPercent: 12, resetsAt: hours(200) }),
    ],
  })], { now }).cards[0]!, zh, 'zh-CN', now, true);
  assert.deepEqual(go.rows.map(row => [row.label, row.valueText]), [['5h 窗口', '91%'], ['每周窗口', '70%'], ['每月窗口', '88%']]);
  assert.equal(go.rows.some(row => row.label === '额度窗口' || row.valueText === '—'), false);
});

test('an unavailable window and a credits window never become a fake pool', () => {
  const card = groupQuotaEntriesByChannel([quotaCard('openai', 'ChatGPT 订阅', {
    channelId: 'openai', sourceKind: 'provider', freshness: 'fresh',
    windows: [
      quotaWindow({ id: 'weekly', kind: 'weekly', remainingPercent: 55, resetsAt: hours(20) }),
      { id: 'primary_window', kind: 'rolling_5h', available: false, label: 'glm-0' },
      { id: 'credits', kind: 'session', label: 'credits', remainingPercent: 0 },
    ],
  })]).cards[0]!;
  const view = presentQuotaChannel(card, zh, 'zh-CN', now, true);
  assert.equal(card.tone, 'ok');
  assert.equal(card.metric.kind === 'percent' && card.metric.value, 55);
  assert.equal(view.rows.some(row => row.valueText === '暂不可用'), true);
  assert.equal(view.rows.some(row => /glm-0|credits|子池/.test(row.label)), false);
});

test('runtime cards dedupe by channel and a ChatGPT subscription hides the local Codex engine', () => {
  const runtime = { ...snapshot([]), quotaChannels: [
    { channelId: 'cursor', sourceKind: 'runtime' as const, freshness: 'fresh' as const, windows: [quotaWindow({ id: '30d', kind: 'monthly' as const, remainingPercent: 80, resetsAt: hours(10) })] },
    { channelId: 'codex', sourceKind: 'runtime' as const, freshness: 'fresh' as const, windows: [quotaWindow({ id: 'weekly', kind: 'weekly' as const, remainingPercent: 10, resetsAt: hours(10) })] },
  ] };
  const cards = groupQuotaEntriesByChannel([
    quotaCard('cursor', 'Cursor', { channelId: 'cursor', sourceKind: 'provider', freshness: 'fresh', planTier: 'Ultra', windows: [quotaWindow({ id: 'models', kind: 'model_pool', label: 'Cursor Models', remainingPercent: 40, resetsAt: hours(10) })] }),
    quotaCard('chatgpt', 'ChatGPT 订阅', { channelId: 'openai', sourceKind: 'provider', freshness: 'fresh', windows: [quotaWindow({ id: 'weekly', kind: 'weekly', remainingPercent: 20, resetsAt: hours(10) })] }, { authMethod: 'oauth_chatgpt', channelId: 'openai' }),
  ], { now, runtimeSnapshot: runtime }).cards;
  assert.equal(cards.filter(card => card.channelId === 'cursor').length, 1);
  assert.equal(cards.some(card => card.channelId === 'codex'), false);
  assert.equal(cards.find(card => card.channelId === 'cursor')?.planTier, 'Ultra');
});

test('two provider accounts with the same channel id both stay visible', () => {
  const cards = groupQuotaEntriesByChannel([
    quotaCard('deepseek-work', 'DeepSeek 工作', {
      channelId: 'deepseek', sourceKind: 'provider', freshness: 'fresh', windows: [],
      balances: [{ currency: 'CNY', total: '10.00' }],
    }),
    quotaCard('deepseek-personal', 'DeepSeek 个人', {
      channelId: 'deepseek', sourceKind: 'provider', freshness: 'fresh', windows: [],
      balances: [{ currency: 'CNY', total: '20.00' }],
    }),
  ], {
    now,
    runtimeSnapshot: { ...snapshot([]), quotaChannels: [{
      channelId: 'deepseek', sourceKind: 'runtime', freshness: 'fresh', windows: [],
      balances: [{ currency: 'CNY', total: '99.00' }],
    }] },
  }).cards;
  assert.deepEqual(cards.map(card => card.id), ['deepseek-work', 'deepseek-personal']);
  assert.equal(cards.filter(card => card.channelId === 'deepseek').length, 2);
});

test('oauth_refresh_pending maps to its own actionable status and localized copy rather than lock_busy', () => {
  const zhI18n = createI18n('zh-CN');
  const enI18n = createI18n('en-US');
  assert.equal(zhI18n.t('projectAgent.usageQuota.status.oauth_refresh_pending'), '授权刷新未完成，请重新登录');
  assert.equal(enI18n.t('projectAgent.usageQuota.status.oauth_refresh_pending'), 'Sign-in refresh did not finish; please reconnect');
  assert.equal(refreshFailureText('oauth_refresh_pending', 'zh-CN'), '授权刷新未完成，请重新登录');
  assert.equal(refreshFailureText('oauth_refresh_pending', 'en-US'), 'Sign-in refresh did not finish; please reconnect');

  const compiled = ts.transpileModule(readFileSync(new URL('./useUsageQuotaRead.ts', import.meta.url), 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS },
  }).outputText;
  const exports: Record<string, unknown> = {};
  runInNewContext(compiled, {
    exports,
    require(id: string) {
      if (id === 'react') return {};
      if (id === '../../clientApi') return { clientApi: {} };
      if (id === '../../app/components/accountUsageIdentity') return { accountUsageViewIdentity: () => '' };
      if (id === './usageQuotaModel') return { timestamp: () => null };
      throw new Error(`Unexpected import ${id}`);
    },
  });
  const classifyUsageReason = exports.classifyUsageReason as (code: string) => string | undefined;
  const channelSnapshotStatus = exports.channelSnapshotStatus as (s: UnifiedUsageSnapshot, p: LlmProviderConfigView) => string;
  const channelFailed = exports.channelFailed as (o: { status: string }) => boolean;

  assert.equal(classifyUsageReason('oauth_refresh_pending'), 'oauth_refresh_pending');
  assert.equal(classifyUsageReason('credential_oauth_refresh_pending'), 'oauth_refresh_pending');
  assert.equal(classifyUsageReason('lock_busy'), 'lock_busy');
  assert.equal(classifyUsageReason('auth_expired'), 'auth_expired');
  assert.equal(channelFailed({ status: 'oauth_refresh_pending' }), true);

  const grokProvider = { id: 'grok', groupId: 'grok', name: 'Grok 官方', authMethod: 'oauth_grok', channelId: 'grok' } as LlmProviderConfigView;
  const grokPendingSnapshot: UnifiedUsageSnapshot = {
    ...snapshot([]),
    l3: { status: 'unavailable', freshness: 'unavailable', missingReason: 'oauth_refresh_pending' },
  };
  assert.equal(channelSnapshotStatus(grokPendingSnapshot, grokProvider), 'oauth_refresh_pending');
});

test('english presentation uses the same credits and countdown words', () => {
  const view = presentQuotaChannel(groupQuotaEntriesByChannel([quotaCard('chatgpt', 'ChatGPT', {
    channelId: 'openai', sourceKind: 'provider', planTier: 'Pro', freshness: 'fresh',
    credits: { hasCredits: true, unlimited: false, balance: 4739, resetTokensRemaining: 2 },
    windows: [quotaWindow({ id: 'weekly', kind: 'weekly', remainingPercent: 0, resetsAt: hours(30) })],
  })]).cards[0]!, createI18n('en').t, 'en', now);
  assert.match(view.summary, /Weekly exhausted · 4,739 credits left/);
  assert.match(view.summary, /Resets in 1d 6h/);
});
