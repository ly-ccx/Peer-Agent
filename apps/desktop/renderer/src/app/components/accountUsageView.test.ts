import test from 'node:test';
import assert from 'node:assert/strict';
import { accountUsageChannelLines, accountUsageLines } from './accountUsageView.ts';

test('view/balance/precision/zero/paid-granted', () => {
  const text = accountUsageLines({ success: true, balances: [{ currency: 'CNY', total: '0.000000001', paid: '0', granted: '0.000000001', source: 'api_key', scope: 'account' }] }, true).join('\n');
  assert.match(text, /0\.000000001/);
  assert.match(text, /充值: CNY 0/);
  assert.match(text, /account \/ api_key/);
});
test('view/multiple-windows/missing-percent/not-zero', () => {
  const text = accountUsageLines({ success: true, windows: [{ id: 'plan', used: 5, limit: 10 }, { id: 'weekly', usedPercent: 0, resetsAt: '2026-09-06' }] }, false).join('\n');
  assert.match(text, /plan: 5 \/ 10/);
  assert.match(text, /weekly: 0.0% used/);
  assert.match(text, /resets 2026-09-06/);
});
for (const success of [true, false]) test(`view/local/remote-${success}/stale`, () => {
  const text = accountUsageLines({ success, stale: true, status: 'timeout', localUsage: { source: 'local', scope: 'local_only', requests: 0, inputTokens: 0, outputTokens: 0, note: 'Not account billing' } }, false).join('\n');
  assert.match(text, /Stale data/);
  assert.match(text, /local usage/);
  assert.doesNotMatch(text, /Estimated cost/);
  if (!success) assert.match(text, /timed out/);
});
test('view/unavailable-and-empty', () => {
  assert.deepEqual(accountUsageLines(undefined, true), []);
  assert.match(accountUsageLines({ success: false, unavailable: [{ dimension: 'balance', reason: 'Needs session', requiredAuth: 'web_session' }] }, false).join('\n'), /Needs session \(web_session\)/);
});
test('view/quota-channel/credits', () => {
  const now = Date.parse('2026-12-07T00:00:00.000Z');
  const text = accountUsageChannelLines({
    channelId: 'openai', sourceKind: 'provider', planTier: 'Pro', freshness: 'fresh',
    credits: { hasCredits: true, unlimited: false, balance: 4739, resetTokensRemaining: 2 },
    windows: [{ id: 'weekly', kind: 'weekly', label: 'weekly', remainingPercent: 0, resetsAt: new Date(now + 30 * 60 * 60 * 1000).toISOString() }],
  }, true, now, 'ChatGPT 订阅').join('\n');
  assert.match(text, /Pro/);
  assert.match(text, /可用积分 4,739/);
  assert.match(text, /可重置速率限制 2 次/);
  assert.doesNotMatch(text, /\bcredits\b/);
});
