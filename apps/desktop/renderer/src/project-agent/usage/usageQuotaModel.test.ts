import assert from 'node:assert/strict';
import test from 'node:test';
import { createI18n } from '@peer-agent/i18n';
import type { LlmProviderConfigView, UnifiedUsageSnapshot, UsageDailyBucket, UsageDailySourceBucket } from '@peer-agent/protocol';
import {
  activeDays, activityTotals, balanceTotals, formatMoney, hasQuotaAlert, localLogOff,
  quotaItems, quotaTone, type ChannelUsage,
} from './usageQuotaModel.ts';

const emptyLayer = { status: 'unavailable', freshness: 'unavailable' } as const;
const empty: UnifiedUsageSnapshot = {
  schemaVersion: 1, observedAt: '2026-12-05', account: null,
  l1: emptyLayer, l2: [], l3: emptyLayer, l4: emptyLayer, interruptions: [],
};
const channel = (snapshot: UnifiedUsageSnapshot, groupId = 'deepseek'): ChannelUsage => ({
  groupId, provider: { id: groupId, name: groupId, channelId: groupId } as LlmProviderConfigView, snapshot,
});

test('official balances are aggregated independently by currency, and stay out of daily spend', () => {
  const items = quotaItems([
    channel({ ...empty, l4: { status: 'observed', vendor: { status: 'observed', balances: [
      { currency: 'CNY', total: '180.20' }, { currency: 'USD', total: '42' }, { currency: null, total: '100' },
    ], spend: [{ currency: 'USD', period: 'total', amount: '80' }] } } }),
    channel({ ...empty, l4: { status: 'unavailable', vendor: { status: 'observed', balances: [
      { currency: 'CNY', total: '6' }, { currency: 'USD', total: '3' },
    ] } } }, 'moonshot'),
  ]);
  const balances = balanceTotals(items);
  assert.deepEqual([...balances], [['CNY', 186.2], ['USD', 45]]);
  assert.equal(formatMoney(balances.get('CNY')!, 'CNY', 'en-US'), '¥186.20');
  assert.equal(formatMoney(balances.get('USD')!, 'USD', 'en-US'), '$45.00');
  assert.deepEqual(activityTotals([]).apiActual, {});
  assert.equal(items.find(item => item.kind === 'balance')?.remaining, undefined);
});

const usage = (tokens: number, estimatedCostUsd: number | null): UsageDailySourceBucket => ({
  totalTokens: tokens, inputTokens: tokens, outputTokens: 0, cacheWriteTokens: 0, cacheReadTokens: 0,
  estimatedCostUsd, missingPrices: estimatedCostUsd === null ? 1 : 0, sessions: 1, observations: 1,
});
const days: UsageDailyBucket[] = Array.from({ length: 30 }, (_, index) => ({
  date: String(index + 1), totalTokens: 15, estimatedCostUsd: 0, missingPrices: 1, sessions: 2, observations: 2,
  bySource: { peer: usage(10, 0), claude_code: usage(5, null) },
}));

test('period and source scopes preserve complete counts and distinguish missing from observed zero prices', () => {
  assert.equal(activityTotals(activeDays(days, '30d')).sessions, 60);
  assert.equal(activityTotals(activeDays(days, '7d')).tokens, 105);
  assert.equal(activityTotals(activeDays(days, 'daily')).tokens, 15);
  const unpriced = activityTotals(activeDays(days, '7d'), 'claude_code');
  assert.deepEqual(unpriced.subscriptionEquivalent, {});
  assert.equal(unpriced.missingPrices, 7);
  assert.equal(unpriced.sessions, 7);
  assert.equal(activityTotals(days, 'peer').apiActual.USD, 0);
});

test('ring thresholds and the footer alert have distinct rules', () => {
  for (const [remaining, tone] of [[14, 'danger'], [19.5, 'danger'], [20, 'warn'], [49, 'warn'], [50, 'ok'], [undefined, 'muted']] as const) {
    assert.equal(quotaTone(remaining), tone);
  }
  for (const remainingPercent of [15, 16]) {
    const snapshots = [channel({ ...empty, l3: { status: 'observed', windows: [
      { window: { window: '5h', remainingPercent } },
    ] } }, 'codex')];
    assert.equal(hasQuotaAlert(empty, snapshots, quotaItems(snapshots)), remainingPercent === 15);
  }
  assert.equal(hasQuotaAlert(undefined, [], []), false);
  assert.equal(hasQuotaAlert({ ...empty, l4: { status: 'observed', warning: 'local_budget_warning' } }, [], []), true);
  const interruption = { kind: 'rate_limited' } as UnifiedUsageSnapshot['interruptions'][number];
  assert.equal(hasQuotaAlert({ ...empty, interruptions: [interruption] }, [], []), true);
});

test('local log opt-in is per source and is independent of the subscription view', () => {
  assert.equal(localLogOff('peer', []), false);
  assert.equal(localLogOff('codex', []), true);
  assert.equal(localLogOff('claude_code', ['codex']), true);
  assert.equal(localLogOff('codex', ['codex']), false);
  assert.equal(createI18n('zh-CN').t('projectAgent.usageQuota.title'), '额度与用量');
  assert.equal(createI18n('en-US').t('projectAgent.usageQuota.title'), 'Usage & Quotas');
});

test('cost activity keeps currency and settlement basis independent', () => {
  const day = {
    ...days[0],
    estimatedCostUsd: 2,
    costByCurrency: { USD: 9, CNY: 12 },
    apiActualByCurrency: { USD: 2, CNY: 12 },
    subscriptionEquivalentByCurrency: { USD: 7 },
  };
  const total = activityTotals([day]);
  assert.deepEqual(total.apiActual, { USD: 2, CNY: 12 });
  assert.deepEqual(total.subscriptionEquivalent, { USD: 7 });
});
