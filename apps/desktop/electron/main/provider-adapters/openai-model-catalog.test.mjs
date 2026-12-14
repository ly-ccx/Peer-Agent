import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  SUBSCRIPTION_CATALOG,
  FALLBACK_MODELS,
  DEFAULT_SUBSCRIPTION_MODEL,
  SUBSCRIPTION_MODEL_IDS,
  getSubscriptionModelMetadata,
  isChatModel,
  isLikelyChatModel,
  normalizeApiModelList,
  isSubscriptionUsableModel,
  listOpenAICompatibleModels,
  listModelCatalogForChannel,
  listSubscriptionModels,
  sortNewestFirst,
} from './openai-model-catalog.mjs';

test('isChatModel keeps gpt/o families, drops non-chat', () => {
  assert.equal(isChatModel('gpt-5.5'), true);
  assert.equal(isChatModel('gpt-4o'), true);
  assert.equal(isChatModel('o3'), true);
  assert.equal(isChatModel('chatgpt-4o-latest'), true);
  assert.equal(isChatModel('text-embedding-3-large'), false);
  assert.equal(isChatModel('whisper-1'), false);
  assert.equal(isChatModel('dall-e-3'), false);
  assert.equal(isChatModel('gpt-4o-transcribe'), false);
  assert.equal(isChatModel(undefined), false);
});

test('sortNewestFirst orders by created desc, missing last', () => {
  const sorted = sortNewestFirst([
    { id: 'a', created: 100 },
    { id: 'b' },
    { id: 'c', created: 300 },
    { id: 'd', created: 200 },
  ]);
  assert.deepEqual(sorted.map((m) => m.id), ['c', 'd', 'a', 'b']);
});

test('subscription catalog: default is independent of catalog order', () => {
  assert.equal(DEFAULT_SUBSCRIPTION_MODEL, 'gpt-6.2-astra');
  assert.equal(SUBSCRIPTION_CATALOG[1].id, 'gpt-6.2-astra');
  assert.equal(SUBSCRIPTION_CATALOG[2].id, 'gpt-6.2-sol');
  // FALLBACK_MODELS 是同一份清单的兼容别名。
  assert.equal(FALLBACK_MODELS, SUBSCRIPTION_CATALOG);
});

test('GPT-6.2 Astra and Sol use subscription context with official capability and pricing metadata', () => {
  const astra = getSubscriptionModelMetadata('gpt-6.2-astra');
  assert.ok(isSubscriptionUsableModel(astra?.id));
  assert.equal(astra.label, 'GPT-6.2 Astra');
  assert.equal(astra.contextWindow, 400_000);
  assert.equal(astra.maxOutputTokens, 128_000);
  assert.equal(astra.inputPrice, 8);
  assert.equal(astra.cacheReadPrice, 0.4);
  assert.equal(astra.outputPrice, 40);
  assert.equal(astra.longContextInputThreshold, 272_000);
  assert.equal(astra.longContextInputPrice, 16);
  assert.equal(astra.longContextCacheReadPrice, 0.8);
  assert.equal(astra.longContextOutputPrice, 60);
  assert.equal(astra.supportsVision, true);
  assert.equal(astra.supportsReasoning, true);
  assert.equal(astra.supportsPromptCaching, true);
  assert.deepEqual(astra.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);

  const sol = getSubscriptionModelMetadata('gpt-6.2-sol');
  assert.ok(isSubscriptionUsableModel(sol?.id));
  assert.equal(sol.label, 'GPT-6.2 Sol');
  assert.equal(sol.contextWindow, 400_000);
  assert.equal(sol.maxOutputTokens, 128_000);
  assert.equal(sol.inputPrice, 2);
  assert.equal(sol.cacheReadPrice, 0.1);
  assert.equal(sol.outputPrice, 10);
  assert.equal(sol.longContextInputThreshold, 272_000);
  assert.equal(sol.longContextInputPrice, 4);
  assert.equal(sol.longContextCacheReadPrice, 0.2);
  assert.equal(sol.longContextOutputPrice, 15);
  assert.equal(sol.supportsVision, true);
  assert.equal(sol.supportsReasoning, true);
  assert.equal(sol.supportsPromptCaching, true);
  assert.deepEqual(sol.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
});

test('subscription catalog no longer contains the retired gpt-5.5 id', () => {
  // gpt-5.5 已被上游 codex 端点下线(404 model_not_found)，必须从内置目录移除。
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5.5'), false);
  assert.equal(getSubscriptionModelMetadata('gpt-5.5'), null);
});

test('GPT-6 Astra uses subscription context with official capability and pricing metadata', () => {
  const model = getSubscriptionModelMetadata('gpt-6-astra');
  assert.ok(model);
  assert.equal(model.label, 'GPT-6 Astra');
  assert.equal(model.contextWindow, 400_000);
  assert.equal(model.maxOutputTokens, 128_000);
  assert.equal(model.inputPrice, 10);
  assert.equal(model.cacheReadPrice, 1);
  assert.equal(model.outputPrice, 50);
  assert.equal(model.supportsVision, true);
  assert.equal(model.supportsReasoning, true);
  assert.equal(model.supportsPromptCaching, true);
  assert.deepEqual(model.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
});

test('GPT-6 Sol and Luna use subscription context with official pricing', () => {
  const expected = new Map([
    ['gpt-6-sol', { label: 'GPT-6 Sol', inputPrice: 2, cacheReadPrice: 0.2, outputPrice: 10 }],
    ['gpt-6-luna', { label: 'GPT-6 Luna', inputPrice: 0.1, cacheReadPrice: 0.01, outputPrice: 0.5 }],
  ]);
  for (const [id, pricing] of expected) {
    const model = getSubscriptionModelMetadata(id);
    assert.ok(model);
    assert.equal(model.label, pricing.label);
    assert.equal(model.contextWindow, 400_000);
    assert.equal(model.maxOutputTokens, 128_000);
    assert.equal(model.inputPrice, pricing.inputPrice);
    assert.equal(model.cacheReadPrice, pricing.cacheReadPrice);
    assert.equal(model.outputPrice, pricing.outputPrice);
    assert.equal(model.supportsVision, true);
    assert.equal(model.supportsReasoning, true);
    assert.equal(model.supportsPromptCaching, true);
    assert.deepEqual(model.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
  }
});

test('GPT-6.1 Sol is selectable with supported reasoning and subscription context', () => {
  const model = getSubscriptionModelMetadata('gpt-6.1-sol');
  assert.ok(isSubscriptionUsableModel(model?.id));
  assert.equal(model.label, 'GPT-6.1 Sol');
  assert.equal(model.contextWindow, 400_000);
  assert.equal(model.maxOutputTokens, 128_000);
  assert.deepEqual(model.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
  assert.equal(model.supportsVision, true);
  assert.equal(model.cacheReadPrice, 0.1);
  assert.equal(model.longContextInputThreshold, 272_000);
  assert.equal(model.longContextInputPrice, 4);
  assert.equal(model.longContextCacheReadPrice, 0.2);
  assert.equal(model.longContextOutputPrice, 15);
  assert.equal(DEFAULT_SUBSCRIPTION_MODEL, 'gpt-6.2-astra');
});

test('GPT-6.1 Terra is selectable independently of Sol with subscription reasoning and pricing', () => {
  const model = getSubscriptionModelMetadata('gpt-6.1-terra');
  assert.ok(isSubscriptionUsableModel(model?.id));
  assert.equal(model.label, 'GPT-6.1 Terra');
  assert.equal(model.contextWindow, 400_000);
  assert.equal(model.maxOutputTokens, 128_000);
  assert.deepEqual(model.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
  assert.equal(model.supportsVision, true);
  assert.equal(model.supportsReasoning, true);
  assert.equal(model.supportsPromptCaching, true);
  assert.equal(model.inputPrice, 1);
  assert.equal(model.cacheReadPrice, 0.05);
  assert.equal(model.outputPrice, 5);
  assert.equal(model.longContextInputThreshold, 272_000);
  assert.equal(model.longContextInputPrice, 2);
  assert.equal(model.longContextCacheReadPrice, 0.1);
  assert.equal(model.longContextOutputPrice, 7.5);
  assert.equal(getSubscriptionModelMetadata('gpt-6.1-sol').inputPrice, 2);
  assert.equal(DEFAULT_SUBSCRIPTION_MODEL, 'gpt-6.2-astra');
});

test('GPT-5.6 legacy subscription models expose cache pricing and max reasoning', () => {
  const expected = new Map([
    ['gpt-5.6-sol', { inputPrice: 5, cacheReadPrice: 0.5, outputPrice: 30 }],
    ['gpt-5.6-terra', { inputPrice: 2.5, cacheReadPrice: 0.25, outputPrice: 15 }],
    ['gpt-5.6-luna', { inputPrice: 1, cacheReadPrice: 0.1, outputPrice: 6 }],
  ]);
  for (const [id, pricing] of expected) {
    const model = getSubscriptionModelMetadata(id);
    assert.ok(model);
    assert.equal(model.contextWindow, 400_000);
    assert.equal(model.inputPrice, pricing.inputPrice);
    assert.equal(model.cacheReadPrice, pricing.cacheReadPrice);
    assert.equal(model.outputPrice, pricing.outputPrice);
    assert.equal(model.supportsPromptCaching, true);
    assert.deepEqual(model.reasoningEffortLevels, ['low', 'default', 'high', 'xhigh', 'max']);
  }
});

test('subscription models expose 400K and 1M context tiers', () => {
  for (const model of SUBSCRIPTION_CATALOG.slice(1)) {
    const contextOption = model.modelOptions?.find((option) => option.id === 'contextTier');
    assert.ok(contextOption, `${model.id} should expose contextTier`);
    assert.equal(contextOption.defaultValue, 400_000);
    assert.deepEqual(
      contextOption.choices.map((choice) => ({
        value: choice.value,
        label: choice.label,
        contextWindow: choice.contextWindow,
      })),
      [
        { value: 400_000, label: '400K', contextWindow: 400_000 },
        { value: 1_000_000, label: '1M', contextWindow: 1_000_000 },
      ],
    );
  }
});

test('subscription model id set covers the catalog, excludes API-only ids', () => {
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5.5'), false);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-6.2-astra'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-6.2-sol'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-6-astra'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-6.1-terra'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-6-sol'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-6-luna'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5.6-sol'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5.6-terra'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5.6-luna'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5.4'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5.4-mini'), true);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5.3-codex-spark'), true);
  // 旧的按量计费命名不在订阅集合内,触发迁移。
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5'), false);
  assert.equal(SUBSCRIPTION_MODEL_IDS.has('gpt-5-codex'), false);
});

test('listSubscriptionModels returns offline catalog (no network)', async () => {
  const res = await listSubscriptionModels({ access: 'tok', accountId: 'acct' });
  assert.equal(res.source, 'builtin');
  assert.equal(res.error, undefined);
  assert.equal(res.models[0].contextWindow, 272_000);
  assert.equal(res.models[0].inputPrice, undefined);
  assert.equal(res.models[0].outputPrice, undefined);
  assert.deepEqual(
    res.models.map((m) => m.id),
    [
      'gpt-6.3-astra',
      'gpt-6.2-astra',
      'gpt-6.2-sol',
      'gpt-6-astra',
      'gpt-6.1-sol',
      'gpt-6.1-terra',
      'gpt-6-sol',
      'gpt-6-luna',
      'gpt-5.6-sol',
      'gpt-5.6-terra',
      'gpt-5.6-luna',
      'gpt-5.4',
      'gpt-5.4-mini',
      'gpt-5.3-codex-spark',
    ],
  );
});

test('listSubscriptionModels returns a copy (caller cannot mutate catalog)', async () => {
  const res = await listSubscriptionModels({});
  res.models.push({ id: 'x', label: 'x' });
  assert.equal(SUBSCRIPTION_CATALOG.length, 14);
});

test('isSubscriptionUsableModel keeps catalog models, drops API-only models', () => {
  assert.equal(isSubscriptionUsableModel('gpt-5.5'), false);
  assert.equal(isSubscriptionUsableModel('gpt-6.2-astra'), true);
  assert.equal(isSubscriptionUsableModel('gpt-6.2-sol'), true);
  assert.equal(isSubscriptionUsableModel('gpt-6-astra'), true);
  assert.equal(isSubscriptionUsableModel('gpt-6-sol'), true);
  assert.equal(isSubscriptionUsableModel('gpt-6-luna'), true);
  assert.equal(isSubscriptionUsableModel('gpt-5.4-mini'), true);
  assert.equal(isSubscriptionUsableModel('gpt-4o'), false);
  assert.equal(isSubscriptionUsableModel('o3'), false);
  assert.equal(isSubscriptionUsableModel('o4-mini'), false);
  assert.equal(isSubscriptionUsableModel(undefined), false);
});

test('isLikelyChatModel keeps third-party chat ids, drops known non-chat ids', () => {
  assert.equal(isLikelyChatModel('deepseek-chat'), true);
  assert.equal(isLikelyChatModel('qwen-max'), true);
  assert.equal(isLikelyChatModel('moonshot-v1-128k'), true);
  assert.equal(isLikelyChatModel('text-embedding-3-large'), false);
  assert.equal(isLikelyChatModel('bge-reranker-v2-m3'), false);
  assert.equal(isLikelyChatModel('whisper-1'), false);
});

test('normalizeApiModelList handles OpenAI-compatible and Gemini payloads', () => {
  assert.deepEqual(
    normalizeApiModelList({ data: [{ id: 'deepseek-chat', created: 300 }, { id: 'text-embedding-3-large', created: 400 }] }, 'openai-chat'),
    [
      { id: 'deepseek-chat', label: 'deepseek-chat', created: 300 },
      { id: 'text-embedding-3-large', label: 'text-embedding-3-large', created: 400 },
    ],
  );
  assert.deepEqual(
    normalizeApiModelList({
      models: [
        { name: 'models/gemini-2.5-pro', displayName: 'Gemini 2.5 Pro', inputTokenLimit: 100, outputTokenLimit: 20, supportedGenerationMethods: ['generateContent'] },
        { name: 'models/gemini-embedding-001', supportedGenerationMethods: ['embedContent'] },
      ],
    }, 'gemini'),
    [{ id: 'gemini-2.5-pro', label: 'Gemini 2.5 Pro', contextWindow: 100, maxOutputTokens: 20 }],
  );
});

test('listOpenAICompatibleModels fetches /models, strips content-type, filters non-chat and sorts newest', async () => {
  let seenUrl = '';
  let seenHeaders = null;
  const res = await listOpenAICompatibleModels({
    baseUrl: 'https://example.test/v1/',
    wire: 'openai-chat',
    headers: { Authorization: 'Bearer key', 'Content-Type': 'application/json', 'X-Custom': '1' },
    fetchImpl: async (url, init) => {
      seenUrl = url;
      seenHeaders = init.headers;
      return {
        ok: true,
        json: async () => ({
          data: [
            { id: 'old-chat', created: 100 },
            { id: 'text-embedding-3-large', created: 999 },
            { id: 'new-chat', created: 300 },
          ],
        }),
      };
    },
  });
  assert.equal(seenUrl, 'https://example.test/v1/models');
  assert.equal(seenHeaders.Authorization, 'Bearer key');
  assert.equal(seenHeaders['X-Custom'], '1');
  assert.equal(seenHeaders['Content-Type'], undefined);
  assert.equal(res.source, 'remote');
  assert.deepEqual(res.models.map((m) => m.id), ['new-chat', 'old-chat']);
});

test('listOpenAICompatibleModels requests the DeepSeek official catalog with Bearer auth', async () => {
  let seenUrl = '';
  let seenHeaders = null;
  const res = await listOpenAICompatibleModels({
    baseUrl: 'https://api.deepseek.com',
    wire: 'openai-chat',
    headers: { Authorization: 'Bearer deepseek-test-key', 'Content-Type': 'application/json' },
    fetchImpl: async (url, init) => {
      seenUrl = url;
      seenHeaders = init.headers;
      return {
        ok: true,
        json: async () => ({
          data: [
            { id: 'deepseek-chat' },
            { id: 'deepseek-reasoner' },
            { id: 'deepseek-embedding' },
          ],
        }),
      };
    },
  });

  assert.equal(seenUrl, 'https://api.deepseek.com/models');
  assert.equal(seenHeaders.Authorization, 'Bearer deepseek-test-key');
  assert.equal(seenHeaders['Content-Type'], undefined);
  assert.equal(res.source, 'remote');
  assert.deepEqual(res.models.map((model) => model.id), ['deepseek-chat', 'deepseek-reasoner']);
});

test('listOpenAICompatibleModels enriches exact IDs while preserving provider fields', async () => {
  const res = await listOpenAICompatibleModels({
    baseUrl: 'https://example.test/v1',
    fetchImpl: async () => ({
      ok: true,
      json: async () => ({ data: [{ id: 'gpt-5.6-terra', contextWindow: 999 }] }),
    }),
    registryFetchImpl: async () => ({
      ok: true,
      json: async () => ({
        custom: {
          models: {
            'gpt-5.6-terra': {
              id: 'gpt-5.6-terra',
              name: 'GPT 5.6 Terra',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 1_050_000, output: 128_000 },
              cost: { input: 2.5, output: 15 },
            },
          },
        },
      }),
    }),
  });

  assert.deepEqual(res.models, [{
    id: 'gpt-5.6-terra',
    label: 'gpt-5.6-terra',
    contextWindow: 999,
    maxOutputTokens: 128_000,
    supportsVision: true,
    supportsReasoning: true,
    inputPrice: 2.5,
    outputPrice: 15,
    metadataSource: 'provider',
    pricingSource: 'models.dev-reference',
  }]);
});

test('listOpenAICompatibleModels keeps provider catalog when registry fetch fails', async () => {
  const res = await listOpenAICompatibleModels({
    baseUrl: 'https://example.test/v1',
    fetchImpl: async () => ({ ok: true, json: async () => ({ data: [{ id: 'unknown-chat' }] }) }),
    registryFetchImpl: async () => { throw new Error('offline'); },
  });
  assert.deepEqual(res.models, [{ id: 'unknown-chat', label: 'unknown-chat' }]);
});

test('listOpenAICompatibleModels rewrites DeepSeek Anthropic chat roots to the OpenAI catalog URL', async () => {
  let seenUrl = '';
  let seenHeaders = null;
  const res = await listOpenAICompatibleModels({
    baseUrl: 'https://api.deepseek.com/anthropic',
    wire: 'anthropic-messages',
    apiKey: 'deepseek-test-key',
    headers: { 'x-api-key': 'deepseek-test-key', 'anthropic-version': '2023-06-01' },
    fetchImpl: async (url, init) => {
      seenUrl = String(url);
      seenHeaders = init.headers;
      return {
        ok: true,
        json: async () => ({ data: [{ id: 'deepseek-chat' }, { id: 'deepseek-reasoner' }] }),
      };
    },
  });
  assert.equal(seenUrl, 'https://api.deepseek.com/models');
  assert.doesNotMatch(seenUrl, /\/anthropic\/v1\/models/);
  assert.equal(seenHeaders.Authorization, 'Bearer deepseek-test-key');
  assert.equal(seenHeaders['x-api-key'], undefined);
  assert.equal(seenHeaders['anthropic-version'], undefined);
  assert.equal(res.source, 'remote');
  assert.deepEqual(res.models.map((model) => model.id), ['deepseek-chat', 'deepseek-reasoner']);
});

test('listOpenAICompatibleModels derives Anthropic and Gemini model endpoints', async () => {
  const urls = [];
  const okResponse = { ok: true, json: async () => ({ data: [{ id: 'claude-sonnet-4-5', created_at: '2025-01-01T00:00:00Z' }] }) };
  await listOpenAICompatibleModels({
    baseUrl: 'https://api.anthropic.com',
    wire: 'anthropic-messages',
    headers: { 'x-api-key': 'key' },
    fetchImpl: async (url) => { urls.push(url); return okResponse; },
  });
  await listOpenAICompatibleModels({
    baseUrl: 'https://generativelanguage.googleapis.com/v1beta',
    wire: 'gemini',
    apiKey: 'a b',
    fetchImpl: async (url) => {
      urls.push(url);
      return { ok: true, json: async () => ({ models: [{ name: 'models/gemini-2.5-flash', supportedGenerationMethods: ['generateContent'] }] }) };
    },
  });
  assert.deepEqual(urls, [
    'https://api.anthropic.com/v1/models',
    'https://generativelanguage.googleapis.com/v1beta/models?key=a%20b',
  ]);
});

test('listOpenAICompatibleModels throws clear HTTP error', async () => {
  await assert.rejects(
    listOpenAICompatibleModels({
      baseUrl: 'https://example.test/v1',
      fetchImpl: async () => ({ ok: false, status: 401, text: async () => 'bad key' }),
    }),
    /models list failed: HTTP 401/,
  );
});

test('listModelCatalogForChannel routes DeepSeek catalog to the OpenAI plane with Bearer auth', async () => {
  let seenUrl = '';
  let seenHeaders = null;
  const res = await listModelCatalogForChannel({
    baseUrl: 'https://api.deepseek.com/anthropic',
    wire: 'anthropic-messages',
    headers: { 'x-api-key': 'deepseek-test-key', 'anthropic-version': '2023-06-01' },
    modelCatalog: {
      channelId: 'deepseek',
      wire: 'openai-chat',
      baseUrl: 'https://api.deepseek.com',
      headers: { Authorization: 'Bearer deepseek-test-key' },
    },
    fetchImpl: async (url, init) => {
      seenUrl = String(url);
      seenHeaders = init.headers;
      return {
        ok: true,
        status: 200,
        json: async () => ({ data: [{ id: 'deepseek-chat' }, { id: 'deepseek-reasoner' }] }),
      };
    },
  });
  assert.equal(seenUrl, 'https://api.deepseek.com/models');
  assert.doesNotMatch(seenUrl, /\/anthropic\/v1\/models/);
  assert.equal(seenHeaders.Authorization, 'Bearer deepseek-test-key');
  assert.equal(seenHeaders['x-api-key'], undefined);
  assert.equal(seenHeaders['anthropic-version'], undefined);
  assert.equal(seenHeaders['Content-Type'], undefined);
  assert.equal(res.source, 'remote');
  assert.deepEqual(res.models.map((model) => model.id), ['deepseek-chat', 'deepseek-reasoner']);
});

test('listModelCatalogForChannel still rewrites DeepSeek Anthropic roots when catalog override is missing', async () => {
  let seenUrl = '';
  let seenHeaders = null;
  const res = await listModelCatalogForChannel({
    baseUrl: 'https://api.deepseek.com/anthropic',
    wire: 'anthropic-messages',
    apiKey: 'deepseek-test-key',
    headers: { 'x-api-key': 'deepseek-test-key', 'anthropic-version': '2023-06-01' },
    fetchImpl: async (url, init) => {
      seenUrl = String(url);
      seenHeaders = init.headers;
      return {
        ok: true,
        json: async () => ({ data: [{ id: 'deepseek-chat' }, { id: 'deepseek-reasoner' }] }),
      };
    },
  });
  assert.equal(seenUrl, 'https://api.deepseek.com/models');
  assert.doesNotMatch(seenUrl, /\/anthropic\/v1\/models/);
  assert.equal(seenHeaders.Authorization, 'Bearer deepseek-test-key');
  assert.equal(seenHeaders['x-api-key'], undefined);
  assert.equal(res.source, 'remote');
});

for (const fallbackCatalog of [undefined, [{ id: 'deepseek-chat' }]]) {
  test(`DeepSeek remote failure rejects without static fallback (${Boolean(fallbackCatalog)})`, async () => {
    await assert.rejects(listModelCatalogForChannel({
      baseUrl: 'https://api.deepseek.com/anthropic',
      wire: 'anthropic-messages',
      modelCatalog: {
        channelId: 'deepseek', wire: 'openai-chat',
        baseUrl: 'https://api.deepseek.com', fallbackCatalog,
      },
      fetchImpl: async () => ({ ok: false, status: 404, text: async () => 'not found' }),
    }), /models list failed: HTTP 404/);
  });
}

for (const ids of [[], ['deepseek-flash', 'deepseek-v4-pro']]) {
  test(`DeepSeek remote IDs are authoritative (${ids.length} models)`, async () => {
    const result = await listModelCatalogForChannel({
      modelCatalog: { channelId: 'deepseek', wire: 'openai-chat', baseUrl: 'https://api.deepseek.com' },
      registryFetchImpl: async () => ({ ok: false }),
      fetchImpl: async () => ({ ok: true, json: async () => ({ data: ids.map((id) => ({ id })) }) }),
    });
    assert.equal(result.source, 'remote');
    assert.deepEqual(result.models.map((model) => model.id).sort(), [...ids].sort());
  });
}

test('other channels retain explicitly configured catalog fallback', async () => {
  const result = await listModelCatalogForChannel({
    modelCatalog: { channelId: 'custom', baseUrl: 'https://example.test', fallbackCatalog: [{ id: 'custom-model' }] },
    fetchImpl: async () => ({ ok: false, status: 500, text: async () => 'boom' }),
  });
  assert.equal(result.source, 'fallback');
  assert.deepEqual(result.models, [{ id: 'custom-model' }]);
});

test('listModelCatalogForChannel keeps plain remote failure for channels without a catalog override', async () => {
  await assert.rejects(
    listModelCatalogForChannel({
      baseUrl: 'https://example.test/v1',
      fetchImpl: async () => ({ ok: false, status: 500, text: async () => 'boom' }),
    }),
    /models list failed: HTTP 500/,
  );
});

test('offline registry and explicit CLI default match desktop definitions', async () => {
  const { readFileSync } = await import('node:fs');
  const registry = JSON.parse(readFileSync(new URL('../../../../../packages/protocol/contracts/native-cli/model-oauth-registry.json', import.meta.url)));
  assert.deepEqual(registry.subscriptionCatalog, SUBSCRIPTION_CATALOG);
  assert.equal(registry.defaultSubscriptionModel, DEFAULT_SUBSCRIPTION_MODEL);
  assert.deepEqual(SUBSCRIPTION_CATALOG[0].reasoningEffortLevels, ['low','medium','high','xhigh','max','ultra','persistent']);
});

for (const wire of ['gemini', 'anthropic-messages']) {
  test(wire + ' follows pages and rejects repeated cursors', async () => {
    const gemini = wire === 'gemini';
    const urls = [];
    const config = { wire, baseUrl: 'https://example.test', fetchImpl: async url => {
      urls.push(new URL(url));
      const id = 'model-' + urls.length;
      return { ok: true, json: async () => gemini
        ? { models: [{ name: 'models/' + id, supportedGenerationMethods: ['generateContent'] }], nextPageToken: urls.length === 2 ? null : 'a/b' }
        : { data: [{ id }], has_more: urls.length !== 2, last_id: 'a/b' } };
    } };
    const result = await listOpenAICompatibleModels(config);
    assert.equal(result.models.length, 2);
    assert.equal(urls[1].searchParams.get(gemini ? 'pageToken' : 'after_id'), 'a/b');
    await assert.rejects(listOpenAICompatibleModels(config), /models_pagination_invalid/);
  });
}

test('listOpenAICompatibleModels enriches from registryCachePath without re-fetching models.dev', async () => {
  const { mkdtempSync, rmSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const { resetModelsDevRegistryCacheForTests } = await import('./models-dev-registry.mjs');

  const dir = mkdtempSync(join(tmpdir(), 'peer-catalog-cache-'));
  const registryCachePath = join(dir, 'cache', 'models-dev-registry.json');
  let registryCalls = 0;
  try {
    resetModelsDevRegistryCacheForTests();
    const first = await listOpenAICompatibleModels({
      baseUrl: 'https://api.openai.com/v1',
      fetchImpl: async () => ({
        ok: true,
        json: async () => ({ data: [{ id: 'gpt-7.2-catalog-cache' }] }),
      }),
      registryFetchImpl: async () => {
        registryCalls += 1;
        return {
          ok: true,
          json: async () => ({
            openai: {
              models: {
                'gpt-7.2-catalog-cache': {
                  id: 'gpt-7.2-catalog-cache',
                  name: 'GPT-7.2 Catalog Cache',
                  reasoning: true,
                  modalities: { input: ['text', 'image'] },
                  limit: { context: 1_050_000, output: 128_000 },
                  reasoning_options: [{ type: 'effort', values: ['low', 'high', 'max'] }],
                  cost: { input: 6, output: 30 },
                },
              },
            },
          }),
        };
      },
      registryCachePath,
    });
    assert.equal(registryCalls, 1);
    assert.equal(first.models[0].supportsVision, true);
    assert.equal(first.models[0].contextWindow, 1_050_000);
    assert.deepEqual(first.models[0].reasoningEffortValues, ['low', 'high', 'max']);

    // Clear in-memory cache; second list should enrich from disk cache without hitting network.
    resetModelsDevRegistryCacheForTests();
    const second = await listOpenAICompatibleModels({
      baseUrl: 'https://api.openai.com/v1',
      fetchImpl: async () => ({
        ok: true,
        json: async () => ({ data: [{ id: 'gpt-7.2-catalog-cache' }] }),
      }),
      registryFetchImpl: async () => {
        registryCalls += 1;
        throw new Error('should not hit network when disk cache is fresh');
      },
      registryCachePath,
    });
    assert.equal(registryCalls, 1);
    assert.equal(second.models[0].supportsVision, true);
    assert.equal(second.models[0].contextWindow, 1_050_000);
    assert.equal(second.models[0].inputPrice, 6);
  } finally {
    resetModelsDevRegistryCacheForTests();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('listOpenAICompatibleModels triggers miss refresh inside 24h cache, throttles private misses for 10 minutes, and refreshes again after cooldown', async () => {
  const { mkdtempSync, rmSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const {
    DEFAULT_CACHE_TTL_MS,
    DEFAULT_MISS_REFRESH_COOLDOWN_MS,
    fetchModelsDevRegistry,
    resetModelsDevRegistryCacheForTests,
  } = await import('./models-dev-registry.mjs');

  const dir = mkdtempSync(join(tmpdir(), 'peer-catalog-miss-refresh-'));
  const registryCachePath = join(dir, 'cache', 'models-dev-registry.json');
  let currentTime = 1_700_000_000_000;
  const now = () => currentTime;
  let registryCalls = 0;

  try {
    resetModelsDevRegistryCacheForTests();
    // Pre-warm 24h disk cache with only gpt-7.2-base, then clear memory cache (simulated restart).
    await fetchModelsDevRegistry({
      fetchImpl: async () => ({
        ok: true,
        json: async () => ({
          openai: {
            models: {
              'gpt-7.2-base': {
                id: 'gpt-7.2-base',
                name: 'GPT-7.2 Base',
                reasoning: true,
                modalities: { input: ['text', 'image'] },
                limit: { context: 512_000, output: 64_000 },
                cost: { input: 4, output: 20 },
              },
            },
          },
        }),
      }),
      cachePath: registryCachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    resetModelsDevRegistryCacheForTests();

    const remotePayloads = [
      {
        openai: {
          models: {
            'gpt-7.2-base': {
              id: 'gpt-7.2-base',
              name: 'GPT-7.2 Base',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 512_000, output: 64_000 },
              cost: { input: 4, output: 20 },
            },
            'gpt-7.3-fresh-catalog': {
              id: 'gpt-7.3-fresh-catalog',
              name: 'GPT-7.3 Fresh Catalog',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 1_050_000, output: 128_000 },
              reasoning_options: [{ type: 'effort', values: ['low', 'medium', 'high', 'max'] }],
              cost: { input: 6, output: 30 },
            },
          },
        },
      },
      {
        openai: {
          models: {
            'gpt-7.2-base': {
              id: 'gpt-7.2-base',
              name: 'GPT-7.2 Base',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 512_000, output: 64_000 },
              cost: { input: 4, output: 20 },
            },
            'gpt-7.4-after-cooldown': {
              id: 'gpt-7.4-after-cooldown',
              name: 'GPT-7.4 After Cooldown',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 2_000_000, output: 256_000 },
              cost: { input: 8, output: 40 },
            },
          },
        },
      },
    ];
    const registryFetchImpl = async () => {
      const payload = remotePayloads[Math.min(registryCalls, remotePayloads.length - 1)];
      registryCalls += 1;
      return { ok: true, json: async () => payload };
    };

    // 1. Inside 24h TTL, encountering an unmatched model triggers 1 remote sync and matches it.
    currentTime += 60_000;
    const first = await listOpenAICompatibleModels({
      baseUrl: 'https://api.openai.com/v1',
      fetchImpl: async () => ({
        ok: true,
        json: async () => ({ data: [{ id: 'gpt-7.2-base' }, { id: 'gpt-7.3-fresh-catalog' }] }),
      }),
      registryFetchImpl,
      registryCachePath,
      registryCacheTtlMs: DEFAULT_CACHE_TTL_MS,
      registryNow: now,
    });
    assert.equal(registryCalls, 1);
    const fresh = first.models.find((model) => model.id === 'gpt-7.3-fresh-catalog');
    assert.equal(fresh?.supportsVision, true);
    assert.equal(fresh?.contextWindow, 1_050_000);
    assert.deepEqual(fresh?.reasoningEffortValues, ['low', 'medium', 'high', 'max']);
    assert.equal(fresh?.inputPrice, 6);

    // 2. Inside 10-minute cooldown, encountering a private unmatched model does NOT re-fetch.
    currentTime += 4 * 60 * 1000;
    const second = await listOpenAICompatibleModels({
      baseUrl: 'https://api.openai.com/v1',
      fetchImpl: async () => ({
        ok: true,
        json: async () => ({ data: [{ id: 'gpt-7.2-base' }, { id: 'corp-private-llm-v1' }] }),
      }),
      registryFetchImpl,
      registryCachePath,
      registryCacheTtlMs: DEFAULT_CACHE_TTL_MS,
      registryNow: now,
    });
    assert.equal(registryCalls, 1);
    assert.equal(second.models.find((model) => model.id === 'gpt-7.2-base')?.contextWindow, 512_000);
    assert.equal(second.models.find((model) => model.id === 'corp-private-llm-v1')?.inputPrice, undefined);

    // 3. After 10-minute cooldown expires (still inside 24h TTL), another miss triggers 1 remote sync.
    currentTime += DEFAULT_MISS_REFRESH_COOLDOWN_MS;
    const third = await listOpenAICompatibleModels({
      baseUrl: 'https://api.openai.com/v1',
      fetchImpl: async () => ({
        ok: true,
        json: async () => ({ data: [{ id: 'gpt-7.2-base' }, { id: 'gpt-7.4-after-cooldown' }] }),
      }),
      registryFetchImpl,
      registryCachePath,
      registryCacheTtlMs: DEFAULT_CACHE_TTL_MS,
      registryNow: now,
    });
    assert.equal(registryCalls, 2);
    const postCooldown = third.models.find((model) => model.id === 'gpt-7.4-after-cooldown');
    assert.equal(postCooldown?.contextWindow, 2_000_000);
    assert.equal(postCooldown?.inputPrice, 8);
  } finally {
    resetModelsDevRegistryCacheForTests();
    rmSync(dir, { recursive: true, force: true });
  }
});

test('listOpenAICompatibleModels degrades gracefully when miss-refresh fails and preserves existing cache and snapshot', async () => {
  const { mkdtempSync, rmSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const {
    DEFAULT_CACHE_TTL_MS,
    DEFAULT_MISS_REFRESH_COOLDOWN_MS,
    fetchModelsDevRegistry,
    resetModelsDevRegistryCacheForTests,
  } = await import('./models-dev-registry.mjs');

  const dir = mkdtempSync(join(tmpdir(), 'peer-catalog-miss-fail-'));
  const registryCachePath = join(dir, 'cache', 'models-dev-registry.json');
  let currentTime = 1_700_000_000_000;
  const now = () => currentTime;
  let registryCalls = 0;

  try {
    resetModelsDevRegistryCacheForTests();
    await fetchModelsDevRegistry({
      fetchImpl: async () => {
        registryCalls += 1;
        return {
          ok: true,
          json: async () => ({
            openai: {
              models: {
                'gpt-7.2-cached-ok': {
                  id: 'gpt-7.2-cached-ok',
                  name: 'GPT-7.2 Cached OK',
                  limit: { context: 512_000, output: 64_000 },
                  cost: { input: 4, output: 20 },
                },
              },
            },
          }),
        };
      },
      cachePath: registryCachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(registryCalls, 1);

    currentTime += DEFAULT_MISS_REFRESH_COOLDOWN_MS;
    const res = await listOpenAICompatibleModels({
      baseUrl: 'https://api.openai.com/v1',
      fetchImpl: async () => ({
        ok: true,
        json: async () => ({
          data: [
            { id: 'gpt-7.2-cached-ok' },
            { id: 'gpt-6.3-astra' },
            { id: 'corp-private-unmatched' },
          ],
        }),
      }),
      registryFetchImpl: async () => {
        registryCalls += 1;
        throw new Error('models.dev offline');
      },
      registryCachePath,
      registryCacheTtlMs: DEFAULT_CACHE_TTL_MS,
      registryNow: now,
    });
    assert.equal(registryCalls, 2);
    assert.equal(res.source, 'remote');
    assert.equal(res.models.find((model) => model.id === 'gpt-7.2-cached-ok')?.contextWindow, 512_000);
    assert.equal(res.models.find((model) => model.id === 'gpt-6.3-astra')?.supportsVision, true);
    assert.equal(res.models.find((model) => model.id === 'corp-private-unmatched')?.inputPrice, undefined);
  } finally {
    resetModelsDevRegistryCacheForTests();
    rmSync(dir, { recursive: true, force: true });
  }
});
