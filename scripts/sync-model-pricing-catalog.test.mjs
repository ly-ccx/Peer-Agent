import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { canonicalJson, compileCatalog } from './sync-model-pricing-catalog.mjs';

const snapshotPath = new URL('../packages/protocol/src/model-pricing-catalog.json', import.meta.url);
const sha256 = (data) => createHash('sha256').update(data).digest('hex');

test('compiles rates, time windows and service tiers from the three offline inputs', () => {
  const models = JSON.stringify({
    openai: { models: { 'gpt-5.4': { name: 'GPT Test', cost: { input: 2, output: 9, cache_read: 0.2 } } } },
    zhipuai: { models: { 'glm-5.3': { cost: { input: 1.103, output: 3.862 } } } },
  });
  const genai = JSON.stringify([
    { id: 'openai', models: [{
      id: 'gpt-5.4',
      prices: [
        { prices: { input_mtok: { base: 2, tiers: [{ start: 200000, price: 4 }] }, output_mtok: 9 } },
        { constraint: { start_date: '2026-12-01', end_date: '2027-01-01' }, prices: { input_mtok: 3, input_audio_mtok: 5 } },
      ],
      price_variants: [{ when: { service_tier: 'flex' }, prices: { input_mtok: 1, output_mtok: 4 } }],
    }] },
  ]);
  const cny = JSON.stringify({
    sources: { zhipuai: 'https://docs.bigmodel.cn/cn/guide/start/pricing' },
    models: [{ provider: 'zhipuai', id: 'glm-5.3', currency: 'CNY',
      effectiveFrom: '2026-12-05', rates: { input: '8', output: '28' } }],
  });
  const compile = () => compileCatalog(models, genai, cny, '2026-12-05');
  const catalog = compile();
  assert.equal(canonicalJson(compile()), canonicalJson(catalog));
  const [gpt, glm] = catalog.models;
  assert.deepEqual(gpt.reference, { input: '2', output: '9', cacheRead: '0.2' });
  assert.deepEqual(gpt.official[0].rates.input, { base: '2', tiers: [{ above: 200000, rate: '4' }] });
  assert.deepEqual(gpt.official[1], {
    effectiveFrom: '2026-12-01', effectiveUntil: '2027-01-01', rates: { input: '3', audioInput: '5' },
  });
  assert.equal(gpt.official[2].tier, 'flex');
  assert.equal(glm.reference, undefined);
  assert.equal(glm.cny[0].currency, 'CNY');
  assert.equal(catalog.sources['models.dev'].sha256, sha256(models));
});

test('shipped snapshot has deterministic bytes, a validated digest, and all required catalog families', async () => {
  const bytes = await readFile(snapshotPath, 'utf8');
  const catalog = JSON.parse(bytes);
  const { sha256: expected, ...content } = catalog;
  assert.equal(content.schemaVersion, 1);
  assert.ok(Buffer.byteLength(bytes) <= 400_000);
  assert.equal(canonicalJson(catalog) + '\n', bytes);
  assert.equal(expected, sha256(canonicalJson(content)));
  const providers = new Set(content.models.map(model => model.provider));
  for (const key of ['openai', 'anthropic', 'google', 'xai', 'openrouter', 'deepseek', 'alibaba-cn', 'zhipuai', 'moonshotai-cn']) {
    assert.ok(providers.has(key), key);
  }
  assert.throws(() => compileCatalog('{}', '[]', '{}', 'nightly'), /version/);
});
