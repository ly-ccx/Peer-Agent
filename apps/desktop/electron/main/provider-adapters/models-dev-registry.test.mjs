import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import {
  DEFAULT_CACHE_TTL_MS,
  DEFAULT_MISS_REFRESH_COOLDOWN_MS,
  MODELS_DEV_URL,
  buildModelsDevIndex,
  canonicalizeModelId,
  enrichModelsWithRegistry,
  fetchModelsDevRegistry,
  fillMissingPricingFromRegistry,
  lookupModelsDevMetadata,
  refreshModelsDevRegistryOnMiss,
  resetModelsDevRegistryCacheForTests,
  resolveModelsDevCachePath,
} from './models-dev-registry.mjs';

const registryPayload = {
  openai: {
    models: {
      'gpt-5.6-terra': {
        id: 'gpt-5.6-terra',
        name: 'GPT 5.6 Terra',
        reasoning: true,
        modalities: { input: ['text', 'image'] },
        limit: { context: 200_000, output: 64_000 },
        cost: { input: 5, output: 15, cache_read: 0.5, cache_write: 6.25 },
      },
      'gpt-5.4': {
        id: 'gpt-5.4',
        name: 'GPT 5.4',
        cost: { input: 2.5, output: 10, cache_read: 0.25 },
      },
    },
  },
};

test('buildModelsDevIndex indexes exact and canonical ids', () => {
  const index = buildModelsDevIndex(registryPayload);
  assert.equal(index.get('gpt-5.6-terra')?.inputPrice, 5);
  assert.equal(index.get(canonicalizeModelId('GPT-5.6-Terra'))?.outputPrice, 15);
  assert.equal(index.get('gpt54')?.inputPrice, 2.5);
});

test('lookupModelsDevMetadata resolves normalized ids', () => {
  const index = buildModelsDevIndex(registryPayload);
  assert.equal(lookupModelsDevMetadata(index, 'gpt-5.4')?.inputPrice, 2.5);
  assert.equal(lookupModelsDevMetadata(index, 'GPT_5_4')?.outputPrice, 10);
  assert.equal(lookupModelsDevMetadata(index, 'missing-model'), undefined);
});

test('enrichModelsWithRegistry fills missing fields without clobbering provider pricing', () => {
  const index = buildModelsDevIndex(registryPayload);
  const [enriched] = enrichModelsWithRegistry(
    [{ id: 'gpt-5.6-terra', inputPrice: 9, pricingSource: 'provider' }],
    index,
  );
  assert.equal(enriched.inputPrice, 9);
  assert.equal(enriched.outputPrice, 15);
  assert.equal(enriched.pricingSource, 'provider');
  assert.equal(enriched.metadataSource, 'models.dev');
});

test('enrichModelsWithRegistry matches canonical model ids', () => {
  const index = buildModelsDevIndex(registryPayload);
  const [enriched] = enrichModelsWithRegistry([{ id: 'GPT-5_4' }], index);
  assert.equal(enriched.inputPrice, 2.5);
  assert.equal(enriched.pricingSource, 'models.dev-reference');
});

test('manual and Gemini reference prices retain their own billing dimensions', () => {
  const registry = buildModelsDevIndex(registryPayload);
  for (const pricingSource of ['manual', 'gemini-official-reference']) {
    const [model] = enrichModelsWithRegistry([{ id: 'gpt-5.6-terra', inputPrice: 9, pricingSource }], registry);
    assert.equal(model.inputPrice, 9);
    assert.equal(model.outputPrice, undefined);
    assert.equal(model.contextWindow, 200_000);
    assert.equal(model.pricingSource, pricingSource);
  }
});

test('fillMissingPricingFromRegistry only fills blank price fields', () => {
  const index = buildModelsDevIndex(registryPayload);
  const { item, changed } = fillMissingPricingFromRegistry(
    {
      model: 'gpt-5.6-terra',
      inputPrice: 9,
      // output/cache missing
    },
    index,
  );
  assert.equal(changed, true);
  assert.equal(item.inputPrice, 9);
  assert.equal(item.outputPrice, 15);
  assert.equal(item.cacheReadPrice, 0.5);
  assert.equal(item.cacheWritePrice, 6.25);
  assert.equal(item.pricingSource, 'models.dev-reference');
});

test('fillMissingPricingFromRegistry skips provider-owned pricing', () => {
  const index = buildModelsDevIndex(registryPayload);
  const { item, changed } = fillMissingPricingFromRegistry(
    {
      model: 'gpt-5.6-terra',
      pricingSource: 'provider',
    },
    index,
  );
  assert.equal(changed, false);
  assert.equal(item.inputPrice, undefined);
});

test('fillMissingPricingFromRegistry skips cacheWritePrice for ChatGPT subscription models', () => {
  const index = buildModelsDevIndex(registryPayload);
  const { item, changed } = fillMissingPricingFromRegistry(
    {
      model: 'gpt-5.6-terra',
      authMethod: 'oauth_chatgpt',
      inputPrice: 5,
      outputPrice: 15,
      cacheReadPrice: 0.5,
      // cacheWrite intentionally absent — subscription migrate clears it
    },
    index,
  );
  assert.equal(changed, false);
  assert.equal(item.cacheWritePrice, undefined);
});

test('fillMissingPricingFromRegistry still fills non-cacheWrite prices for ChatGPT subscription models', () => {
  const index = buildModelsDevIndex(registryPayload);
  const { item, changed } = fillMissingPricingFromRegistry(
    {
      model: 'gpt-5.6-terra',
      authMethod: 'oauth_chatgpt',
      // all prices missing
    },
    index,
  );
  assert.equal(changed, true);
  assert.equal(item.inputPrice, 5);
  assert.equal(item.outputPrice, 15);
  assert.equal(item.cacheReadPrice, 0.5);
  assert.equal(item.cacheWritePrice, undefined);
  assert.equal(item.pricingSource, 'models.dev-reference');
});

test('fetchModelsDevRegistry uses MODELS_DEV_URL and caches result', async () => {
  resetModelsDevRegistryCacheForTests();
  let calls = 0;
  const fetchImpl = async (url) => {
    calls += 1;
    assert.equal(url, MODELS_DEV_URL);
    return {
      ok: true,
      json: async () => registryPayload,
    };
  };
  const first = await fetchModelsDevRegistry({ fetchImpl, cacheTtlMs: 60_000 });
  const second = await fetchModelsDevRegistry({ fetchImpl, cacheTtlMs: 60_000 });
  assert.equal(calls, 1);
  assert.equal(first.get('gpt-5.6-terra')?.label, 'GPT 5.6 Terra');
  assert.equal(second.get('gpt-5.6-terra')?.label, 'GPT 5.6 Terra');
});

test('registry client uses the bundled pricing catalog on network failure', async () => {
  resetModelsDevRegistryCacheForTests();
  const registry = await fetchModelsDevRegistry({
    fetchImpl: async () => { throw new Error('offline'); },
  });
  assert.ok(registry.size > 0);
  assert.equal(registry.get('gpt-5.3-codex')?.inputPrice, 1.75);
});

test('offline registry keeps domestic and routed prices scoped by endpoint', async () => {
  const registry = await fetchModelsDevRegistry();
  const [domestic] = enrichModelsWithRegistry([{ id: 'kimi-k3' }], registry, 'https://api.moonshot.cn/v1');
  const [overseas] = enrichModelsWithRegistry([{ id: 'kimi-k3' }], registry, 'https://api.moonshot.ai/v1');
  assert.equal(domestic.currency, 'CNY');
  assert.equal(domestic.inputPrice, 20);
  assert.equal(overseas.currency, undefined);
  assert.equal(overseas.inputPrice, 3);
});

test('offline bundled snapshot includes openai/gpt-6.3-astra with full vision, window, effort and pricing', async () => {
  const registry = await fetchModelsDevRegistry();
  const meta = lookupModelsDevMetadata(registry, 'gpt-6.3-astra', 'https://api.openai.com/v1');
  assert.ok(meta);
  assert.equal(meta.supportsVision, true);
  assert.equal(meta.supportsReasoning, true);
  assert.equal(meta.contextWindow, 1_050_000);
  assert.equal(meta.maxOutputTokens, 128_000);
  assert.deepEqual(meta.reasoningEffortValues, ['low', 'medium', 'high', 'xhigh', 'max']);
  assert.equal(typeof meta.inputPrice, 'number');
  assert.equal(typeof meta.outputPrice, 'number');
});

test('buildModelsDevIndex prioritizes primary providers over aggregators and indexes provider/id keys', () => {
  const index = buildModelsDevIndex({
    requesty: {
      models: {
        'gpt-6.3-astra': {
          id: 'gpt-6.3-astra',
          name: 'Requesty GPT 6.3 Astra',
          reasoning: true,
          modalities: { input: ['text'] },
          limit: { context: 128_000, output: 16_000 },
          reasoning_options: [{ type: 'effort', values: ['low', 'high'] }],
          cost: { input: 12, output: 60 },
        },
      },
    },
    concentrate: {
      models: {
        'gpt-6.3-astra': {
          id: 'gpt-6.3-astra',
          name: 'Concentrate GPT 6.3 Astra',
          modalities: { input: ['text'] },
          reasoning_options: [{ type: 'effort', values: ['medium'] }],
        },
      },
    },
    openai: {
      models: {
        'gpt-6.3-astra': {
          id: 'gpt-6.3-astra',
          name: 'GPT-6.3 Astra',
          reasoning: true,
          modalities: { input: ['text', 'image'] },
          limit: { context: 1_050_000, output: 128_000 },
          reasoning_options: [{ type: 'effort', values: ['low', 'medium', 'high', 'xhigh', 'max'] }],
          cost: { input: 8, output: 40, cache_read: 0.4, cache_write: 10 },
        },
      },
    },
  });

  const unprefixed = lookupModelsDevMetadata(index, 'gpt-6.3-astra');
  assert.equal(unprefixed?.label, 'GPT-6.3 Astra');
  assert.equal(unprefixed?.supportsVision, true);
  assert.equal(unprefixed?.contextWindow, 1_050_000);
  assert.deepEqual(unprefixed?.reasoningEffortValues, ['low', 'medium', 'high', 'xhigh', 'max']);

  const openaiScoped = lookupModelsDevMetadata(index, 'openai/gpt-6.3-astra');
  assert.equal(openaiScoped?.label, 'GPT-6.3 Astra');
  assert.equal(openaiScoped?.inputPrice, 8);

  const requestyScoped = lookupModelsDevMetadata(index, 'requesty/gpt-6.3-astra');
  assert.equal(requestyScoped?.label, 'Requesty GPT 6.3 Astra');
  assert.equal(requestyScoped?.supportsVision, false);
  assert.deepEqual(requestyScoped?.reasoningEffortValues, ['low', 'high']);

  const concentrateScoped = lookupModelsDevMetadata(index, 'concentrate/gpt-6.3-astra');
  assert.deepEqual(concentrateScoped?.reasoningEffortValues, ['medium']);
});

test('online merge preserves domestic CNY pricing while adding brand-new online models for enrich and backfill', async () => {
  resetModelsDevRegistryCacheForTests();
  const onlinePayload = {
    'moonshotai-cn': {
      models: {
        'kimi-k3': {
          id: 'kimi-k3',
          name: 'Kimi K3',
          reasoning: true,
          modalities: { input: ['text', 'image'] },
          limit: { context: 1_048_576, output: 1_048_576 },
          // Upstream USD-converted cost must NEVER overwrite bundled CNY pricing.
          cost: { input: 3, output: 15, cache_read: 0.3, cache_write: 3 },
        },
      },
    },
    moonshotai: {
      models: {
        'kimi-k3': {
          id: 'kimi-k3',
          name: 'Kimi K3',
          reasoning: true,
          modalities: { input: ['text', 'image'] },
          limit: { context: 1_048_576, output: 1_048_576 },
          cost: { input: 3, output: 15, cache_read: 0.3, cache_write: 3 },
        },
      },
    },
    openai: {
      models: {
        'gpt-7.0-orbit-test': {
          id: 'gpt-7.0-orbit-test',
          name: 'GPT-7.0 Orbit Test',
          reasoning: true,
          modalities: { input: ['text', 'image'] },
          limit: { context: 2_000_000, output: 256_000 },
          reasoning_options: [{ type: 'effort', values: ['low', 'medium', 'high', 'max'] }],
          cost: { input: 9, output: 45, cache_read: 0.9 },
        },
      },
    },
  };

  const registry = await fetchModelsDevRegistry({
    fetchImpl: async () => ({ ok: true, json: async () => onlinePayload }),
    cacheTtlMs: 60_000,
  });

  // Domestic CN endpoint keeps bundled CNY currency and RMB rates.
  const [domestic] = enrichModelsWithRegistry([{ id: 'kimi-k3' }], registry, 'https://api.moonshot.cn/v1');
  const [overseas] = enrichModelsWithRegistry([{ id: 'kimi-k3' }], registry, 'https://api.moonshot.ai/v1');
  assert.equal(domestic.currency, 'CNY');
  assert.equal(domestic.inputPrice, 20);
  assert.equal(domestic.outputPrice, 100);
  assert.equal(overseas.currency, undefined);
  assert.equal(overseas.inputPrice, 3);

  // Brand-new online-only model can be enriched and backfilled.
  const [enrichedNew] = enrichModelsWithRegistry([{ id: 'gpt-7.0-orbit-test' }], registry, 'https://api.openai.com/v1');
  assert.equal(enrichedNew.supportsVision, true);
  assert.equal(enrichedNew.supportsReasoning, true);
  assert.equal(enrichedNew.contextWindow, 2_000_000);
  assert.equal(enrichedNew.maxOutputTokens, 256_000);
  assert.deepEqual(enrichedNew.reasoningEffortValues, ['low', 'medium', 'high', 'max']);
  assert.equal(enrichedNew.inputPrice, 9);
  assert.equal(enrichedNew.outputPrice, 45);

  const { item: backfilledNew, changed } = fillMissingPricingFromRegistry(
    { model: 'gpt-7.0-orbit-test', baseUrl: 'https://api.openai.com/v1' },
    registry,
  );
  assert.equal(changed, true);
  assert.equal(backfilledNew.supportsVision, true);
  assert.equal(backfilledNew.contextWindow, 2_000_000);
  assert.equal(backfilledNew.maxOutputTokens, 256_000);
  assert.equal(backfilledNew.inputPrice, 9);
});

test('disk cache lifecycle: writes atomically on first fetch, serves warm cache with 0 network calls, falls back to stale cache + offline on TTL expiry failure', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'peer-models-dev-cache-'));
  try {
    const cachePath = resolveModelsDevCachePath(dir);
    assert.equal(cachePath, path.join(dir, 'cache', 'models-dev-registry.json'));

    let currentTime = 1_700_000_000_000;
    const now = () => currentTime;
    let fetchCalls = 0;
    const onlinePayload = {
      openai: {
        models: {
          'gpt-7.1-cache-test': {
            id: 'gpt-7.1-cache-test',
            name: 'GPT-7.1 Cache Test',
            reasoning: true,
            modalities: { input: ['text', 'image'] },
            limit: { context: 512_000, output: 64_000 },
            reasoning_options: [{ type: 'effort', values: ['low', 'high'] }],
            cost: { input: 4, output: 20 },
          },
        },
      },
    };

    resetModelsDevRegistryCacheForTests();
    const first = await fetchModelsDevRegistry({
      fetchImpl: async () => {
        fetchCalls += 1;
        return { ok: true, json: async () => onlinePayload };
      },
      cachePath,
      cacheTtlMs: 60_000,
      now,
    });
    assert.equal(fetchCalls, 1);
    assert.equal(first.get('gpt-7.1-cache-test')?.contextWindow, 512_000);
    // Verify atomic write left no temp files and wrote schemaVersion 1.
    const cacheDirFiles = readdirSync(path.dirname(cachePath));
    assert.deepEqual(cacheDirFiles, ['models-dev-registry.json']);
    const persisted = JSON.parse(readFileSync(cachePath, 'utf8'));
    assert.equal(persisted.schemaVersion, 1);
    assert.equal(persisted.fetchedAt, currentTime);
    assert.equal(persisted.data.openai.models['gpt-7.1-cache-test'].limit.context, 512_000);

    // Reset in-memory cache; second call within TTL hits disk cache with 0 network calls.
    resetModelsDevRegistryCacheForTests();
    currentTime += 10_000;
    const second = await fetchModelsDevRegistry({
      fetchImpl: async () => {
        fetchCalls += 1;
        throw new Error('should not be called while disk cache is fresh');
      },
      cachePath,
      cacheTtlMs: 60_000,
      now,
    });
    assert.equal(fetchCalls, 1);
    assert.equal(second.get('gpt-7.1-cache-test')?.supportsVision, true);
    // Offline baseline is also merged on disk-cache load.
    const [domesticWarm] = enrichModelsWithRegistry([{ id: 'kimi-k3' }], second, 'https://api.moonshot.cn/v1');
    assert.equal(domesticWarm.currency, 'CNY');
    assert.equal(domesticWarm.inputPrice, 20);

    // Advance past TTL and simulate network failure -> degrades gracefully to stale disk cache + offline.
    resetModelsDevRegistryCacheForTests();
    currentTime += 120_000;
    const third = await fetchModelsDevRegistry({
      fetchImpl: async () => {
        fetchCalls += 1;
        throw new Error('network down');
      },
      cachePath,
      cacheTtlMs: 60_000,
      now,
    });
    assert.equal(fetchCalls, 2);
    assert.equal(third.get('gpt-7.1-cache-test')?.inputPrice, 4);
    assert.equal(third.get('gpt-5.3-codex')?.inputPrice, 1.75);
    const [domesticStale] = enrichModelsWithRegistry([{ id: 'kimi-k3' }], third, 'https://api.moonshot.cn/v1');
    assert.equal(domesticStale.currency, 'CNY');
    assert.equal(domesticStale.inputPrice, 20);
  } finally {
    resetModelsDevRegistryCacheForTests();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('fillMissingPricingFromRegistry backfills missing capabilities/windows without clobbering existing values and stays idempotent', () => {
  const index = buildModelsDevIndex({
    openai: {
      models: {
        'gpt-6.3-astra': {
          id: 'gpt-6.3-astra',
          name: 'GPT-6.3 Astra',
          reasoning: true,
          modalities: { input: ['text', 'image'] },
          limit: { context: 1_050_000, output: 128_000 },
          reasoning_options: [{ type: 'effort', values: ['low', 'medium', 'high', 'xhigh', 'max'] }],
          cost: { input: 8, output: 40, cache_read: 0.4, cache_write: 10 },
        },
      },
    },
  });

  // 1. Blank non-subscription record gets capabilities, window, effort, and pricing.
  const first = fillMissingPricingFromRegistry(
    { model: 'gpt-6.3-astra', baseUrl: 'https://api.openai.com/v1' },
    index,
  );
  assert.equal(first.changed, true);
  assert.equal(first.item.supportsVision, true);
  assert.equal(first.item.supportsReasoning, true);
  assert.equal(first.item.contextWindow, 1_050_000);
  assert.equal(first.item.maxOutputTokens, 128_000);
  assert.deepEqual(first.item.reasoningEffortValues, ['low', 'medium', 'high', 'xhigh', 'max']);
  assert.equal(first.item.inputPrice, 8);
  assert.equal(first.item.pricingSource, 'models.dev-reference');
  assert.equal(first.item.metadataSource, 'models.dev');

  // Strict idempotency on repeated invocation.
  const second = fillMissingPricingFromRegistry(first.item, index);
  assert.equal(second.changed, false);
  assert.equal(second.item, first.item);

  // 2. Existing explicit false/true/custom values are NEVER overwritten.
  const preserved = fillMissingPricingFromRegistry(
    {
      model: 'gpt-6.3-astra',
      supportsVision: false,
      supportsReasoning: false,
      contextWindow: 64_000,
      maxOutputTokens: 8_192,
      reasoningEffortValues: ['high'],
    },
    index,
  );
  assert.equal(preserved.changed, true); // prices filled
  assert.equal(preserved.item.supportsVision, false);
  assert.equal(preserved.item.supportsReasoning, false);
  assert.equal(preserved.item.contextWindow, 64_000);
  assert.equal(preserved.item.maxOutputTokens, 8_192);
  assert.deepEqual(preserved.item.reasoningEffortValues, ['high']);
  assert.equal(fillMissingPricingFromRegistry(preserved.item, index).changed, false);

  // 3. Manual pricing skips pricing and preserves pricingSource, while filling missing capabilities.
  const manualPricing = fillMissingPricingFromRegistry(
    { model: 'gpt-6.3-astra', pricingSource: 'manual', inputPrice: 99 },
    index,
  );
  assert.equal(manualPricing.changed, true);
  assert.equal(manualPricing.item.pricingSource, 'manual');
  assert.equal(manualPricing.item.inputPrice, 99);
  assert.equal(manualPricing.item.outputPrice, undefined);
  assert.equal(manualPricing.item.supportsVision, true);
  assert.equal(manualPricing.item.contextWindow, 1_050_000);
  assert.equal(fillMissingPricingFromRegistry(manualPricing.item, index).changed, false);

  // 4. Manual/provider metadataSource skips capability/window backfill.
  for (const metadataSource of ['manual', 'provider']) {
    const protectedMeta = fillMissingPricingFromRegistry(
      { model: 'gpt-6.3-astra', metadataSource, inputPrice: 8, outputPrice: 40, cacheReadPrice: 0.4, cacheWritePrice: 10 },
      index,
    );
    assert.equal(protectedMeta.changed, false);
    assert.equal(protectedMeta.item.supportsVision, undefined);
    assert.equal(protectedMeta.item.contextWindow, undefined);
    assert.equal(protectedMeta.item.maxOutputTokens, undefined);
    assert.equal(protectedMeta.item.reasoningEffortValues, undefined);
  }

  // 5. ChatGPT OAuth subscription does NOT get API 1M context / vision / effort polluted.
  const subscription = fillMissingPricingFromRegistry(
    {
      model: 'gpt-6.3-astra',
      authMethod: 'oauth_chatgpt',
      contextWindow: 272_000,
      inputPrice: 8,
      outputPrice: 40,
      cacheReadPrice: 0.4,
    },
    index,
  );
  assert.equal(subscription.changed, false);
  assert.equal(subscription.item.contextWindow, 272_000);
  assert.equal(subscription.item.supportsVision, undefined);
  assert.equal(subscription.item.maxOutputTokens, undefined);
  assert.equal(subscription.item.reasoningEffortValues, undefined);
  assert.equal(subscription.item.cacheWritePrice, undefined);

  // 6. pricingSource: 'provider' skips both pricing and capability backfill.
  const providerOwned = fillMissingPricingFromRegistry(
    { model: 'gpt-6.3-astra', pricingSource: 'provider' },
    index,
  );
  assert.equal(providerOwned.changed, false);
  assert.equal(providerOwned.item.supportsVision, undefined);
  assert.equal(providerOwned.item.contextWindow, undefined);
  assert.equal(providerOwned.item.inputPrice, undefined);
});

test('miss refresh bypasses fresh 24h cache after 10-minute cooldown, throttles repeats inside cooldown, and allows refresh again once cooldown expires', async () => {
  assert.equal(DEFAULT_MISS_REFRESH_COOLDOWN_MS, 10 * 60 * 1000);
  const dir = mkdtempSync(path.join(tmpdir(), 'peer-models-dev-miss-cooldown-'));
  try {
    const cachePath = resolveModelsDevCachePath(dir);
    let currentTime = 1_700_000_000_000;
    const now = () => currentTime;
    let fetchCalls = 0;

    const payloads = [
      {
        openai: {
          models: {
            'gpt-7.1-base': {
              id: 'gpt-7.1-base',
              name: 'GPT-7.1 Base',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 512_000, output: 64_000 },
              cost: { input: 4, output: 20 },
            },
          },
        },
      },
      {
        openai: {
          models: {
            'gpt-7.1-base': {
              id: 'gpt-7.1-base',
              name: 'GPT-7.1 Base',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 512_000, output: 64_000 },
              cost: { input: 4, output: 20 },
            },
            'gpt-7.2-fresh': {
              id: 'gpt-7.2-fresh',
              name: 'GPT-7.2 Fresh',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 1_050_000, output: 128_000 },
              reasoning_options: [{ type: 'effort', values: ['low', 'high', 'max'] }],
              cost: { input: 6, output: 30 },
            },
          },
        },
      },
      {
        openai: {
          models: {
            'gpt-7.1-base': {
              id: 'gpt-7.1-base',
              name: 'GPT-7.1 Base',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 512_000, output: 64_000 },
              cost: { input: 4, output: 20 },
            },
            'gpt-7.3-post-cooldown': {
              id: 'gpt-7.3-post-cooldown',
              name: 'GPT-7.3 Post Cooldown',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 2_000_000, output: 256_000 },
              cost: { input: 7, output: 35 },
            },
          },
        },
      },
    ];

    const fetchImpl = async () => {
      const payload = payloads[Math.min(fetchCalls, payloads.length - 1)];
      fetchCalls += 1;
      return { ok: true, json: async () => payload };
    };

    resetModelsDevRegistryCacheForTests();
    // 1. Initial cold fetch at t=0 caches gpt-7.1-base for 24h and sets lastRemoteFetchAt=t0.
    const initial = await fetchModelsDevRegistry({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(fetchCalls, 1);
    assert.equal(lookupModelsDevMetadata(initial, 'gpt-7.1-base')?.contextWindow, 512_000);
    assert.equal(lookupModelsDevMetadata(initial, 'gpt-7.2-fresh'), undefined);

    // 2. Within 10-minute cooldown (t=+5m), miss refresh is skipped.
    currentTime += 5 * 60 * 1000;
    const throttled = await refreshModelsDevRegistryOnMiss({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
      fallbackRegistry: initial,
    });
    assert.equal(fetchCalls, 1);
    assert.equal(throttled.refreshed, false);
    assert.equal(lookupModelsDevMetadata(throttled.registry, 'gpt-7.2-fresh'), undefined);

    // 3. At exact 10-minute cooldown boundary (t=+10m, still inside 24h TTL), miss refresh runs
    //    and atomically updates both memory and disk cache.
    currentTime += 5 * 60 * 1000;
    const refreshed = await refreshModelsDevRegistryOnMiss({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
      fallbackRegistry: initial,
    });
    assert.equal(fetchCalls, 2);
    assert.equal(refreshed.refreshed, true);
    const freshMeta = lookupModelsDevMetadata(refreshed.registry, 'gpt-7.2-fresh');
    assert.equal(freshMeta?.contextWindow, 1_050_000);
    assert.deepEqual(freshMeta?.reasoningEffortValues, ['low', 'high', 'max']);
    assert.deepEqual(readdirSync(path.dirname(cachePath)), ['models-dev-registry.json']);
    const persisted = JSON.parse(readFileSync(cachePath, 'utf8'));
    assert.equal(persisted.fetchedAt, currentTime);
    assert.equal(persisted.data.openai.models['gpt-7.2-fresh'].limit.context, 1_050_000);

    // 4. Inside 10-minute cooldown after refresh (t=+15m), another private-model miss is skipped.
    currentTime += 5 * 60 * 1000;
    const throttledAgain = await refreshModelsDevRegistryOnMiss({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
      fallbackRegistry: refreshed.registry,
    });
    assert.equal(fetchCalls, 2);
    assert.equal(throttledAgain.refreshed, false);

    // 5. Once cooldown expires again (t=+20m, still inside 24h TTL), remote refresh is allowed again.
    currentTime += 5 * 60 * 1000;
    const afterCooldown = await fetchModelsDevRegistry({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      forceRefresh: true,
      missRefreshCooldownMs: DEFAULT_MISS_REFRESH_COOLDOWN_MS,
      now,
    });
    assert.equal(fetchCalls, 3);
    assert.equal(lookupModelsDevMetadata(afterCooldown, 'gpt-7.3-post-cooldown')?.contextWindow, 2_000_000);
  } finally {
    resetModelsDevRegistryCacheForTests();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('warm 24h disk cache with no in-process remote fetch allows one immediate miss refresh and deduplicates concurrent refreshes', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'peer-models-dev-warm-disk-miss-'));
  try {
    const cachePath = resolveModelsDevCachePath(dir);
    let currentTime = 1_700_000_000_000;
    const now = () => currentTime;
    let seedCalls = 0;

    resetModelsDevRegistryCacheForTests();
    await fetchModelsDevRegistry({
      fetchImpl: async () => {
        seedCalls += 1;
        return {
          ok: true,
          json: async () => ({
            openai: {
              models: {
                'gpt-7.1-warm': {
                  id: 'gpt-7.1-warm',
                  name: 'GPT-7.1 Warm',
                  cost: { input: 3, output: 15 },
                },
              },
            },
          }),
        };
      },
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(seedCalls, 1);

    // Simulate restart: in-memory cache and lastRemoteFetchAt cleared while 24h disk cache stays fresh.
    resetModelsDevRegistryCacheForTests();
    currentTime += 60_000;
    let remoteCalls = 0;
    const fetchImpl = async () => {
      remoteCalls += 1;
      await Promise.resolve();
      return {
        ok: true,
        json: async () => ({
          openai: {
            models: {
              'gpt-7.1-warm': {
                id: 'gpt-7.1-warm',
                name: 'GPT-7.1 Warm',
                cost: { input: 3, output: 15 },
              },
              'gpt-7.2-newly-published': {
                id: 'gpt-7.2-newly-published',
                name: 'GPT-7.2 Newly Published',
                reasoning: true,
                modalities: { input: ['text', 'image'] },
                limit: { context: 1_000_000, output: 128_000 },
                cost: { input: 5, output: 25 },
              },
            },
          },
        }),
      };
    };

    const warm = await fetchModelsDevRegistry({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(remoteCalls, 0);
    assert.equal(lookupModelsDevMetadata(warm, 'gpt-7.1-warm')?.inputPrice, 3);
    assert.equal(lookupModelsDevMetadata(warm, 'gpt-7.2-newly-published'), undefined);

    // Two concurrent miss refreshes coalesce into a single remote request.
    const [firstMiss, secondMiss] = await Promise.all([
      refreshModelsDevRegistryOnMiss({
        fetchImpl,
        cachePath,
        cacheTtlMs: DEFAULT_CACHE_TTL_MS,
        now,
        fallbackRegistry: warm,
      }),
      refreshModelsDevRegistryOnMiss({
        fetchImpl,
        cachePath,
        cacheTtlMs: DEFAULT_CACHE_TTL_MS,
        now,
        fallbackRegistry: warm,
      }),
    ]);
    assert.equal(remoteCalls, 1);
    assert.equal(firstMiss.refreshed, true);
    assert.equal(secondMiss.refreshed, true);
    assert.equal(lookupModelsDevMetadata(firstMiss.registry, 'gpt-7.2-newly-published')?.contextWindow, 1_000_000);

    // Subsequent miss within cooldown skips network.
    currentTime += 60_000;
    const skipped = await refreshModelsDevRegistryOnMiss({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
      fallbackRegistry: firstMiss.registry,
    });
    assert.equal(remoteCalls, 1);
    assert.equal(skipped.refreshed, false);
  } finally {
    resetModelsDevRegistryCacheForTests();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('miss refresh failure degrades gracefully, preserves warm cache and bundled snapshot, and still enters cooldown', async () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'peer-models-dev-miss-fail-'));
  try {
    const cachePath = resolveModelsDevCachePath(dir);
    let currentTime = 1_700_000_000_000;
    const now = () => currentTime;
    let fetchCalls = 0;

    resetModelsDevRegistryCacheForTests();
    const initial = await fetchModelsDevRegistry({
      fetchImpl: async () => {
        fetchCalls += 1;
        return {
          ok: true,
          json: async () => ({
            openai: {
              models: {
                'gpt-7.1-preserved': {
                  id: 'gpt-7.1-preserved',
                  name: 'GPT-7.1 Preserved',
                  limit: { context: 512_000, output: 64_000 },
                  cost: { input: 4, output: 20 },
                },
              },
            },
          }),
        };
      },
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(fetchCalls, 1);
    const initialFetchedAt = currentTime;

    // Advance past 10-minute cooldown (still within 24h TTL) and fail the remote miss refresh.
    currentTime += DEFAULT_MISS_REFRESH_COOLDOWN_MS;
    const failed = await refreshModelsDevRegistryOnMiss({
      fetchImpl: async () => {
        fetchCalls += 1;
        throw new Error('models.dev unreachable');
      },
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
      fallbackRegistry: initial,
    });
    assert.equal(fetchCalls, 2);
    assert.equal(failed.refreshed, false);
    // Warm cache, bundled snapshot, and domestic CNY pricing all stay intact.
    assert.equal(lookupModelsDevMetadata(failed.registry, 'gpt-7.1-preserved')?.contextWindow, 512_000);
    assert.equal(lookupModelsDevMetadata(failed.registry, 'gpt-5.3-codex')?.inputPrice, 1.75);
    const [domestic] = enrichModelsWithRegistry([{ id: 'kimi-k3' }], failed.registry, 'https://api.moonshot.cn/v1');
    assert.equal(domestic.currency, 'CNY');
    assert.equal(domestic.inputPrice, 20);
    // Disk cache remains untouched.
    const persisted = JSON.parse(readFileSync(cachePath, 'utf8'));
    assert.equal(persisted.fetchedAt, initialFetchedAt);
    assert.equal(persisted.data.openai.models['gpt-7.1-preserved'].limit.context, 512_000);

    // Another miss 1 minute later does not hammer the failing endpoint during cooldown.
    currentTime += 60_000;
    const throttledAfterFailure = await refreshModelsDevRegistryOnMiss({
      fetchImpl: async () => {
        fetchCalls += 1;
        throw new Error('should not retry within cooldown');
      },
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
      fallbackRegistry: failed.registry,
    });
    assert.equal(fetchCalls, 2);
    assert.equal(throttledAfterFailure.refreshed, false);
  } finally {
    resetModelsDevRegistryCacheForTests();
    rmSync(dir, { recursive: true, force: true });
  }
});
