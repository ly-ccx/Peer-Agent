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
  const payload = [(1 << 3) | 1];
  const view = new DataView(new ArrayBuffer(8));
  view.setFloat64(0, used, true);
  payload.push(...new Uint8Array(view.buffer));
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
});
