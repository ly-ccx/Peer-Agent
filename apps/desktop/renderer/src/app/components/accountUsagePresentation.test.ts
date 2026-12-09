import test from 'node:test';
import assert from 'node:assert/strict';
import { describeQuotaChannel, usageMoney, usageNumber, usageTime, usageWindow, usageWindows, usageScope, usageSource, usageAuth, usageDimension, usageFailure } from './accountUsagePresentation.ts';

for (const zh of [true, false]) {
  const lang = zh ? 'zh' : 'en';
  test(`presentation/${lang}/money/vendor-exact-local-rounded`, () => {
    assert.equal(usageMoney('1234.123456789012345', 'CNY', zh), 'CNY 1,234.123456789012345');
    assert.equal(usageMoney('-0.42', 'CNY', zh), 'CNY -0.42');
    assert.equal(usageMoney('0', 'USD', zh), 'USD 0.00');
    assert.equal(usageMoney(24.208992943999995, 'USD', zh), 'USD 24.21');
    assert.equal(usageMoney(0.00001, 'USD', zh), 'USD <0.01');
  });
  test(`presentation/${lang}/numbers-time/internal-enums`, () => {
    assert.equal(usageNumber(1374, zh), '1,374');
    assert.equal(usageNumber(undefined, zh), '—');
    assert.ok(usageNumber(28134424, zh, true).length < 12);
    assert.ok(!usageTime('2026-09-05T09:14:12.146Z', zh).includes('T09:14:12.146Z'));
    assert.equal(usageTime('invalid', zh), '—');
    assert.notEqual(usageScope('api_key', zh), 'api_key');
    assert.notEqual(usageSource('api_key', zh), 'api_key');
    assert.notEqual(usageDimension('balance', zh), 'balance');
    assert.notEqual(usageAuth('web_session', zh), 'web_session');
    assert.ok(usageFailure('fetch_failed', zh));
  });
  for (const [name, input, expected] of [
    ['zero', { usedPercent: 0 }, 0], ['remaining', { remainingPercent: 5 }, 95],
    ['counts', { used: 25, limit: 50 }, 50], ['missing', {}, undefined],
    ['zero-limit', { used: 0, limit: 0 }, undefined], ['over-limit', { usedPercent: 120 }, 100],
  ] as const) test(`presentation/${lang}/window/${name}`, () => {
    const result = usageWindow({ id: 'w', ...input }, zh);
    assert.equal(result.percent, expected);
    if (name === 'over-limit') assert.equal(result.text, '120%');
    assert.equal(result.tone, expected !== undefined && expected >= 90 ? 'high' : 'normal');
  });
}
test('presentation/legacy/oauth-no-duplicate-window', () => {
  assert.equal(usageWindows({ success: true, usedPercent: 20 }).length, 1);
  assert.equal(usageWindows({ success: true, usedPercent: 20, windows: [{ id: 'w' }] }).length, 1);
  assert.equal(usageWindows({ success: false }).length, 0);
});

test('presentation/quota-channel/credits-and-plan', () => {
  const now = Date.parse('2026-12-07T00:00:00.000Z');
  const described = describeQuotaChannel({
    channelId: 'openai', sourceKind: 'provider', planTier: 'Pro', freshness: 'fresh',
    credits: { hasCredits: true, unlimited: false, balance: 4739, resetTokensRemaining: 2 },
    windows: [{ id: 'weekly', kind: 'weekly', remainingPercent: 0, resetsAt: new Date(now + 30 * 60 * 60 * 1000).toISOString() }],
  }, true, now, 'ChatGPT 订阅');
  assert.equal(described?.card.planTier, 'Pro');
  assert.equal(described?.card.tone, 'warn');
  assert.match(described?.view.summary ?? '', /每周已用完 · 仍有 4,739 积分可用/);
  assert.equal(described?.view.credits?.value, '4,739');
  assert.equal(described?.view.rows.some(row => row.label === 'credits'), false);
});

test('presentation/quota-channel/glm-and-opencode-windows', () => {
  const now = Date.parse('2026-12-07T00:00:00.000Z');
  const hours = (value: number) => new Date(now + value * 60 * 60 * 1000).toISOString();
  const glm = describeQuotaChannel({
    channelId: 'glm-coding-plan-cn', sourceKind: 'provider', planTier: 'Max', freshness: 'fresh',
    windows: [
      { id: '5h', kind: 'rolling_5h', window: '5h', remainingPercent: 72, usedPercent: 28, resetsAt: hours(6) },
      { id: 'weekly', kind: 'weekly', window: 'weekly', remainingPercent: 40, usedPercent: 60, resetsAt: hours(24 * 6 + 1) },
    ],
  }, true, now, 'GLM Coding Plan（国区）');
  assert.equal(glm?.card.planTier, 'Max');
  assert.deepEqual(glm?.view.rows.map(row => [row.label, row.valueText]), [['5h 窗口', '72%'], ['每周窗口', '40%']]);
  assert.match(glm?.view.summary ?? '', /后重置/);
  assert.equal(glm?.view.rows.some(row => row.label === '额度窗口' || row.valueText === '—'), false);
  const go = describeQuotaChannel({
    channelId: 'opencode-go', sourceKind: 'provider', freshness: 'fresh',
    windows: [
      { id: '5h', kind: 'rolling_5h', window: '5h', remainingPercent: 91, usedPercent: 9, resetsAt: hours(4) },
      { id: 'weekly', kind: 'weekly', window: 'weekly', remainingPercent: 70, usedPercent: 30, resetsAt: hours(20) },
      { id: 'monthly', kind: 'monthly', window: 'monthly', remainingPercent: 88, usedPercent: 12, resetsAt: hours(200) },
    ],
  }, true, now, 'OpenCode Go');
  assert.deepEqual(go?.view.rows.map(row => [row.label, row.valueText]), [['5h 窗口', '91%'], ['每周窗口', '70%'], ['每月窗口', '88%']]);
  assert.match(go?.view.summary ?? '', /后重置/);
  assert.equal(go?.view.rows.some(row => row.label === '额度窗口' || row.valueText === '—'), false);
});
