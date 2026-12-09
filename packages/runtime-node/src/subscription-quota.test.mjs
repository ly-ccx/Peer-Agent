import test from 'node:test';
import assert from 'node:assert/strict';
import { fetchChatGptUsage, fetchGrokQuota } from './subscription-quota.mjs';

function varint(value) {
  const out = [];
  let rest = Math.floor(value);
  while (rest > 0x7f) {
    out.push((rest & 0x7f) | 0x80);
    rest = Math.floor(rest / 128);
  }
  out.push(rest);
  return out;
}

function grokFrame(used, reset) {
  return grokFloats([used], reset);
}

function grokFloats(values, reset) {
  const payload = [];
  for (const used of values) {
    payload.push((1 << 3) | 1);
    const view = new DataView(new ArrayBuffer(8));
    view.setFloat64(0, used, true);
    payload.push(...new Uint8Array(view.buffer));
  }
  payload.push((2 << 3) | 0, ...varint(reset));
  const body = new Uint8Array(5 + payload.length);
  new DataView(body.buffer).setUint32(1, payload.length);
  body.set(payload, 5);
  return body;
}

test('chatgpt/null-primary-string-percent-keeps-plan', async () => {
  const reset = Math.floor(Date.now() / 1000) + 3 * 24 * 3600;
  const payload = {
    plan_type: 'pro',
    rate_limit: {
      primary_window: null,
      secondary_window: { used_percent: '28', limit_window_seconds: 604800, reset_at: reset },
    },
  };
  const result = await fetchChatGptUsage({
    accessToken: 'fixture-token',
    fetchImpl: async () => new Response(JSON.stringify(payload), { status: 200 }),
  });
  assert.equal(result.planLabel, 'Pro');
  assert.equal(result.windows[0].id, '5h');
  assert.equal(result.windows[0].kind, 'rolling_5h');
  assert.equal(result.windows[0].available, false);
  assert.equal(result.windows[1].id, 'weekly');
  assert.equal(result.windows[1].kind, 'weekly');
  assert.equal(result.windows[1].usedPercent, 28);
  assert.equal(result.windows[1].remainingPercent, 72);
  assert.equal(JSON.stringify(result).includes('fixture-token'), false);
});

test('chatgpt/exhausted-weekly-keeps-credit-balance', async () => {
  const reset = Math.floor(Date.now() / 1000) + 3 * 24 * 3600;
  const payload = {
    plan_type: 'pro',
    rate_limit: {
      primary_window: { used_percent: 100, limit_window_seconds: 604800, reset_at: reset },
      secondary_window: null,
    },
    credits: { has_credits: true, unlimited: false, balance: '4739', approx_local_messages: 12 },
    rate_limit_reset_credits: { available_count: 2 },
    code_review_rate_limit: {
      primary_window: { used_percent: 10, limit_window_seconds: 604800, reset_at: reset },
    },
  };
  const result = await fetchChatGptUsage({
    accessToken: 'fixture-token',
    fetchImpl: async () => new Response(JSON.stringify(payload), { status: 200 }),
  });
  assert.equal(result.planLabel, 'Pro');
  assert.equal(result.windows[0].id, 'weekly');
  assert.equal(result.windows[0].kind, 'weekly');
  assert.equal(result.windows[0].usedPercent, 100);
  assert.equal(result.windows[0].remainingPercent, 0);
  assert.equal(result.credits.hasCredits, true);
  assert.equal(result.credits.unlimited, false);
  assert.equal(result.credits.balance, 4739);
  assert.equal(result.credits.approxLocalMessages, 12);
  assert.equal(result.credits.resetTokensRemaining, 2);
  assert.equal(result.windows[1].id, 'code_review_weekly');
  assert.equal(result.balances, undefined);
  const decimal = await fetchChatGptUsage({
    accessToken: 'fixture-token',
    fetchImpl: async () => new Response(JSON.stringify({
      plan_type: 'pro',
      rate_limit: { primary_window: { used_percent: 100, limit_window_seconds: 604800, reset_at: reset } },
      credits: { has_credits: true, unlimited: false, balance: '4739.00' },
    }), { status: 200 }),
  });
  assert.equal(decimal.credits.balance, 4739);
  const cash = await fetchChatGptUsage({
    accessToken: 'fixture-token',
    fetchImpl: async () => new Response(JSON.stringify({
      plan_type: 'pro',
      rate_limit: { primary_window: { used_percent: 1, limit_window_seconds: 18000, reset_at: reset } },
      credits: { has_credits: true, unlimited: false, balance: '$4.20' },
    }), { status: 200 }),
  });
  assert.equal(cash.credits.balance, undefined);
  assert.equal(JSON.stringify(cash).includes('USD'), false);
});

test('grok/weekly-percent-and-ratio-share-one-reset', async () => {
  const reset = Math.floor(Date.now() / 1000) + 7 * 24 * 3600;
  for (const used of [36, 0.36]) {
    const result = await fetchGrokQuota({
      accessToken: `fixture-${used}`,
      fetchImpl: async () => new Response(grokFrame(used, reset), { status: 200 }),
    });
    assert.equal(result.windows[0].id, 'weekly');
    assert.equal(result.windows[0].kind, 'weekly');
    assert.equal(result.usedPercent, 36);
    assert.equal(result.remainingPercent, 64);
    assert.equal(result.resetsAt, new Date(reset * 1000).toISOString());
    assert.equal(JSON.stringify(result).includes('credits'), false);
  }
  const mixed = await fetchGrokQuota({
    accessToken: 'fixture-mixed',
    fetchImpl: async () => new Response(grokFloats([36, 1], reset), { status: 200 }),
  });
  assert.equal(mixed.usedPercent, 36);
  assert.equal(mixed.remainingPercent, 64);
  const ratio = await fetchGrokQuota({
    accessToken: 'fixture-ratio',
    fetchImpl: async () => new Response(grokFloats([0.36], reset), { status: 200 }),
  });
  assert.equal(ratio.usedPercent, 36);
  assert.equal(ratio.remainingPercent, 64);
});
