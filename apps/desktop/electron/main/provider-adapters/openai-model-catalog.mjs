import { geminiReferencePrice } from "./gemini-model-catalog.mjs";
import {
  enrichModelsWithRegistry,
  fetchModelsDevRegistry,
  lookupModelsDevMetadata,
  reasoningEffortValuesFromOptions,
  refreshModelsDevRegistryOnMiss,
} from './models-dev-registry.mjs';
import { fetchWithConnectionRecovery } from '../provider-transports/recovering-fetch.mjs';
import {
  DEEPSEEK_ANTHROPIC_BASE_URL,
  DEEPSEEK_OPENAI_BASE_URL,
} from '../provider-channels.mjs';

// ADR 28 · 仅离线无缓存时使用。在线订阅目录与凭据由 Core 管理。
const SUBSCRIPTION_CONTEXT_OPTIONS = Object.freeze([
  Object.freeze({
    id: 'contextTier',
    label: '上下文',
    kind: 'select',
    defaultValue: 400_000,
    choices: Object.freeze([
      Object.freeze({ value: 400_000, label: '400K', contextWindow: 400_000, inputTokenLimit: 400_000 }),
      Object.freeze({ value: 1_000_000, label: '1M', contextWindow: 1_000_000, inputTokenLimit: 1_000_000 }),
    ]),
  }),
]);

const legacyContext = { contextWindow: 400_000, modelOptions: SUBSCRIPTION_CONTEXT_OPTIONS };

const SUBSCRIPTION_CATALOG = [
  {
    id: 'gpt-6.3-astra',
    label: 'GPT-6.3 Astra',
    contextWindow: 272_000,
    supportsVision: true,
    supportsReasoning: true,
    reasoningDefaultEffort: 'medium',
    reasoningEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'],
  },
  {
    // https://developers.openai.com/api/docs/models/gpt-6.2-astra
    ...legacyContext,
    id: 'gpt-6.2-astra',
    label: 'GPT-6.2 Astra',
    maxOutputTokens: 128_000,
    inputPrice: 8,
    outputPrice: 40,
    cacheReadPrice: 0.4,
    longContextInputThreshold: 272_000,
    longContextInputPrice: 16,
    longContextCacheReadPrice: 0.8,
    longContextOutputPrice: 60,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max'],
  },
  {
    // https://developers.openai.com/api/docs/models/gpt-6.2-sol
    ...legacyContext,
    id: 'gpt-6.2-sol',
    label: 'GPT-6.2 Sol',
    maxOutputTokens: 128_000,
    inputPrice: 2,
    outputPrice: 10,
    cacheReadPrice: 0.1,
    longContextInputThreshold: 272_000,
    longContextInputPrice: 4,
    longContextCacheReadPrice: 0.2,
    longContextOutputPrice: 15,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max'],
  },
  {
    ...legacyContext,
    id: 'gpt-6-astra',
    label: 'GPT-6 Astra',
    maxOutputTokens: 128_000,
    inputPrice: 10,
    outputPrice: 50,
    cacheReadPrice: 1,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max'],
  },
  {
    // https://developers.openai.com/api/docs/models/gpt-6.1-sol
    ...legacyContext,
    id: 'gpt-6.1-sol',
    label: 'GPT-6.1 Sol',
    maxOutputTokens: 128_000,
    inputPrice: 2,
    outputPrice: 10,
    cacheReadPrice: 0.1,
    longContextInputThreshold: 272_000,
    longContextInputPrice: 4,
    longContextCacheReadPrice: 0.2,
    longContextOutputPrice: 15,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max'],
  },
  {
    // https://developers.openai.com/api/docs/models/gpt-6.1-terra (2026-11-02)
    // OAuth reuses Peer's existing local context tiers, not the public API window.
    // Codex advertises low..max; API-only none and delegated ultra are not mapped here.
    ...legacyContext,
    id: 'gpt-6.1-terra',
    label: 'GPT-6.1 Terra',
    maxOutputTokens: 128_000,
    inputPrice: 1,
    outputPrice: 5,
    cacheReadPrice: 0.05,
    longContextInputThreshold: 272_000,
    longContextInputPrice: 2,
    longContextCacheReadPrice: 0.1,
    longContextOutputPrice: 7.5,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max'],
  },
  {
    ...legacyContext,
    id: 'gpt-6-sol',
    label: 'GPT-6 Sol',
    maxOutputTokens: 128_000,
    inputPrice: 2,
    outputPrice: 10,
    cacheReadPrice: 0.2,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max'],
  },
  {
    ...legacyContext,
    id: 'gpt-6-luna',
    label: 'GPT-6 Luna',
    maxOutputTokens: 128_000,
    inputPrice: 0.1,
    outputPrice: 0.5,
    cacheReadPrice: 0.01,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max'],
  },
  // GPT-5.6 家族: codex 端点模型 id 为 gpt-5.6-{sol,terra,luna}。
  // Codex 原生强度包含 xhigh/max 等值；GPT-5.6 完整暴露五档，避免将 xhigh 与 max 压缩为同一产品档位。
  // ChatGPT OAuth 订阅可用上下文窗口为 272k tokens；价格与 cached-input 能力来自 OpenAI 模型目录。
  // 注: gpt-5.5 已被上游 codex 端点下线(404 model_not_found)，不再进入内置目录；
  // 仅修复 label 唯一对应已知别名的旧记录。
  {
    ...legacyContext,
    id: 'gpt-5.6-sol',
    label: 'GPT-5.6 Sol',
    maxOutputTokens: 128_000,
    inputPrice: 5,
    outputPrice: 30,
    cacheReadPrice: 0.5,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'default', 'high', 'xhigh', 'max'],
  },
  {
    ...legacyContext,
    id: 'gpt-5.6-terra',
    label: 'GPT-5.6 Terra',
    maxOutputTokens: 128_000,
    inputPrice: 2.5,
    outputPrice: 15,
    cacheReadPrice: 0.25,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'default', 'high', 'xhigh', 'max'],
  },
  {
    ...legacyContext,
    id: 'gpt-5.6-luna',
    label: 'GPT-5.6 Luna',
    maxOutputTokens: 128_000,
    inputPrice: 1,
    outputPrice: 6,
    cacheReadPrice: 0.1,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: true,
    reasoningEffortLevels: ['low', 'default', 'high', 'xhigh', 'max'],
  },
  {
    ...legacyContext,
    id: 'gpt-5.4',
    label: 'GPT-5.4',
    maxOutputTokens: 128_000,
    inputPrice: 2.5,
    outputPrice: 15,
    cacheReadPrice: 0.25,
    longContextInputThreshold: 272_000,
    longContextInputPrice: 5,
    longContextCacheReadPrice: 0.5,
    longContextOutputPrice: 22.5,
    standardPricing: {
      shortContext: { inputPrice: 2.5, cacheReadPrice: 0.25, outputPrice: 15 },
      longContext: { inputPrice: 5, cacheReadPrice: 0.5, outputPrice: 22.5 },
      longContextInputThreshold: 272_000,
    },
  },
  {
    ...legacyContext,
    id: 'gpt-5.4-mini',
    label: 'GPT-5.4-Mini',
    maxOutputTokens: 128_000,
    inputPrice: 0.75,
    outputPrice: 4.5,
    cacheReadPrice: 0.075,
  },
  { ...legacyContext, id: 'gpt-5.3-codex-spark', label: 'GPT-5.3-Codex-Spark' },
];

// 订阅默认模型(新建订阅 / 迁移旧值时落到此)。
const DEFAULT_SUBSCRIPTION_MODEL = 'gpt-6.2-astra';

const SUBSCRIPTION_MODEL_IDS = new Set(SUBSCRIPTION_CATALOG.map((m) => m.id));
const SUBSCRIPTION_MODEL_METADATA = new Map(SUBSCRIPTION_CATALOG.map((m) => [m.id, m]));

// 向后兼容别名:历史调用/测试以 FALLBACK_MODELS 引用同一份清单。
const FALLBACK_MODELS = SUBSCRIPTION_CATALOG;

function headerValue(headers, name) {
  if (!headers || typeof headers !== 'object') return undefined;
  const target = String(name).toLowerCase();
  for (const [key, value] of Object.entries(headers)) {
    if (key.toLowerCase() === target) return value;
  }
  return undefined;
}

/**
 * DeepSeek Anthropic 平面没有 /v1/models。目录必须改写到 OpenAI 平面
 * (GET https://api.deepseek.com/models + Bearer)，即使调用方漏传 modelCatalog 覆盖。
 * 官方 Anthropic 根地址不受影响。
 */
function rewriteDeepSeekCatalogRequest({ baseUrl, wire, headers = {}, apiKey } = {}) {
  const root = String(baseUrl || '').replace(/\/+$/, '');
  if (!root) return { root, wire, headers: { ...headers } };
  const anthropicRoot = String(DEEPSEEK_ANTHROPIC_BASE_URL).replace(/\/+$/, '');
  const openaiRoot = String(DEEPSEEK_OPENAI_BASE_URL).replace(/\/+$/, '');
  const isDeepSeekAnthropic = root === anthropicRoot
    || root.startsWith(`${anthropicRoot}/`)
    || (/^https?:\/\/api\.deepseek\.com(?:\/|$)/i.test(root) && /\/anthropic(?:\/|$)/i.test(root));
  if (!isDeepSeekAnthropic) {
    return { root, wire, headers: { ...headers } };
  }
  const nextHeaders = {};
  for (const [key, value] of Object.entries(headers)) {
    const lower = key.toLowerCase();
    if (lower === 'x-api-key' || lower === 'anthropic-version' || lower === 'content-type') continue;
    nextHeaders[key] = value;
  }
  const existingAuth = headerValue(headers, 'authorization');
  const bearer = String(apiKey || '').trim()
    || String(existingAuth || '').replace(/^Bearer\s+/i, '').trim()
    || String(headerValue(headers, 'x-api-key') || '').trim();
  if (bearer) nextHeaders.Authorization = `Bearer ${bearer}`;
  return { root: openaiRoot, wire: 'openai-chat', headers: nextHeaders };
}

// Legacy offline membership check only.
function isSubscriptionUsableModel(id) {
  if (typeof id !== 'string') return false;
  return SUBSCRIPTION_MODEL_IDS.has(id);
}

// 仅保留对话相关模型(gpt / o 系列),过滤 embedding / tts / whisper / image 等。
function isChatModel(id) {
  if (typeof id !== 'string') return false;
  if (/embedding|whisper|tts|dall-e|image|moderation|audio|realtime|transcribe|search/i.test(id)) {
    return false;
  }
  return /^(gpt|o\d|chatgpt)/i.test(id);
}

// 按创建时间"新→旧"排序;无 created 的保持原序靠后。
function sortNewestFirst(models) {
  return [...models].sort((a, b) => (b.created ?? 0) - (a.created ?? 0));
}

function getSubscriptionModelMetadata(id) {
  return SUBSCRIPTION_MODEL_METADATA.get(id) || null;
}

function resolveSubscriptionContextWindow(metadata, values = {}) {
  const definition = metadata?.modelOptions?.find(
    (option) => option?.id === 'contextTier' && option.kind === 'select',
  );
  if (!definition) return metadata?.contextWindow;
  const selectedValue = values?.contextTier ?? definition.defaultValue;
  const choice = definition.choices?.find((candidate) => candidate.value === selectedValue)
    || definition.choices?.find((candidate) => candidate.value === definition.defaultValue)
    || definition.choices?.[0];
  return choice?.contextWindow ?? metadata?.contextWindow;
}

// Offline fallback for callers without Core.
export async function listSubscriptionModels(_tokens) {
  return { models: [...SUBSCRIPTION_CATALOG], source: 'builtin' };
}

// api_key provider 的对话模型判定(排除式)。
//
// 与 isChatModel(包含式,仅认 gpt/o 家族)不同:自带 API key 的 provider 可能是任意
// OpenAI 兼容后端(DeepSeek / Qwen / Kimi / 各类网关),模型 id 不遵循 openai 命名。
// 若沿用 isChatModel 会把 deepseek-chat、qwen-max 等全部误杀,故这里改为"排除已知
// 非对话类型(embedding / tts / 语音 / 图像 / 重排 等)",其余一律保留。
function isLikelyChatModel(id) {
  if (typeof id !== 'string' || !id) return false;
  return !/embedding|whisper|tts|dall-?e|image|vision-encoder|moderation|audio|realtime|transcribe|speech|rerank|guard|stable-?diffusion|clip|bge|reranker/i.test(id);
}

// 将不同 OpenAI 兼容 / Anthropic / Gemini 后端的列模型响应归一为 LlmModelInfo[]。
// - OpenAI 兼容: { data: [{ id, created }] }
// - Anthropic:   { data: [{ id, display_name, created_at }] }
// - Gemini:      { models: [{ name, displayName, inputTokenLimit, outputTokenLimit,
//                             supportedGenerationMethods }] }
function finiteCatalogNumber(...values) {
  const value = values.find((candidate) => typeof candidate === 'number' && Number.isFinite(candidate) && candidate >= 0);
  return value;
}

function normalizeApiModelList(data, wire) {
  if (wire === 'gemini') {
    const arr = Array.isArray(data?.models) ? data.models : [];
    return arr
      .filter((m) => m?.name
        && (!Array.isArray(m.supportedGenerationMethods)
          || m.supportedGenerationMethods.includes('generateContent')))
      .map((m) => {
        const id = String(m.name).replace(/^models\//, '');
        return {
          id,
          label: m.displayName || id,
          contextWindow: m.inputTokenLimit,
          maxOutputTokens: m.outputTokenLimit,
        };
      });
  }
  const arr = Array.isArray(data?.data)
    ? data.data
    : (Array.isArray(data?.models) ? data.models : []);
  return arr
    .map((m) => {
      const id = String(m?.id ?? m?.name ?? '');
      const createdRaw = typeof m?.created === 'number'
        ? m.created
        : (typeof m?.created_at === 'string' ? Date.parse(m.created_at) / 1000 : undefined);
      const inputModalities = m?.architecture?.input_modalities ?? m?.supported_input_modalities;
      const pricing = m?.pricing ?? {};
      const contextWindow = finiteCatalogNumber(m?.contextWindow, m?.context_window, m?.context_length);
      const maxOutputTokens = finiteCatalogNumber(
        m?.maxOutputTokens,
        m?.max_output_tokens,
        m?.max_completion_tokens,
        m?.top_provider?.max_completion_tokens,
      );
      const inputPrice = finiteCatalogNumber(m?.inputPrice, pricing.input, pricing.prompt);
      const outputPrice = finiteCatalogNumber(m?.outputPrice, pricing.output, pricing.completion);
      const cacheReadPrice = finiteCatalogNumber(m?.cacheReadPrice, pricing.cache_read);
      const cacheWritePrice = finiteCatalogNumber(m?.cacheWritePrice, pricing.cache_write);
      const providerMetadataPresent = [contextWindow, maxOutputTokens, inputPrice, outputPrice, cacheReadPrice, cacheWritePrice]
        .some((value) => value !== undefined)
        || Array.isArray(inputModalities)
        || typeof m?.supportsReasoning === 'boolean'
        || typeof m?.reasoning === 'boolean';
      const model = {
        id,
        label: m?.display_name || m?.name || id,
      };
      // 部分兼容网关(opencode-go 等)会在 /models 条目上带 reasoning 声明;
      // 原样提取 effort values,供拉取→落库→运行时档位链路使用。
      const declaredEffortValues = reasoningEffortValuesFromOptions(m?.reasoning_options);
      const optionalFields = {
        created: Number.isFinite(createdRaw) ? createdRaw : undefined,
        contextWindow,
        maxOutputTokens,
        supportsVision: Array.isArray(inputModalities)
          ? inputModalities.map((value) => String(value).toLowerCase()).includes('image')
          : undefined,
        supportsReasoning: typeof m?.supportsReasoning === 'boolean'
          ? m.supportsReasoning
          : (typeof m?.reasoning === 'boolean' ? m.reasoning : undefined),
        reasoningEffortValues: declaredEffortValues,
        inputPrice,
        outputPrice,
        cacheReadPrice,
        cacheWritePrice,
        currency: ['USD', 'CNY'].includes(pricing.currency ?? m?.currency) ? (pricing.currency ?? m?.currency) : undefined,
        metadataSource: providerMetadataPresent ? 'provider' : undefined,
        pricingSource: [inputPrice, outputPrice, cacheReadPrice, cacheWritePrice].some((value) => value !== undefined)
          ? 'provider'
          : undefined,
      };
      for (const [key, value] of Object.entries(optionalFields)) {
        if (value !== undefined) model[key] = value;
      }
      return model;
    })
    .filter((m) => m.id);
}

function hasUnmatchedCatalogModels(models, registry, baseUrl) {
  return models.some((model) => {
    const modelId = model?.id ?? model?.model;
    if (typeof modelId !== 'string' || !modelId.trim()) return false;
    return lookupModelsDevMetadata(registry, modelId, baseUrl) === undefined;
  });
}

/**
 * 从自带 API key 的 provider 远程拉取可用模型(OpenAI /models 及兼容端点)。
 *
 * baseUrl 沿用 provider 已解析的根地址(与对话端点同源),按 wire 派生列模型路径:
 * - openai-chat / openai-responses: `${root}/models`(root 通常已含 /v1)
 * - anthropic-messages:             `${root}/v1/models`
 * - gemini:                         `${root}/models?key=<apiKey>`
 *
 * headers 复用对话请求的鉴权头(Authorization / x-api-key / anthropic-version 等),
 * 仅剔除只对 POST 有意义的 Content-Type。拉取成功返回 source='remote'。
 *
 * @param {{ baseUrl?: string, headers?: Record<string,string>, wire?: string,
 *           apiKey?: string, timeoutMs?: number, fetchImpl?: typeof fetch,
 *           registryFetchImpl?: typeof fetch, registryCachePath?: string,
 *           registryCacheTtlMs?: number, registryMissRefreshCooldownMs?: number,
 *           registryNow?: () => number, missRefreshCooldownMs?: number,
 *           now?: () => number,
 *           modelCatalog?: { wire?: string, baseUrl?: string,
 *                            headers?: Record<string,string>, fallbackCatalog?: Array<{id:string,label:string}> } }} params
 * @returns {Promise<{ models: Array<{id:string,label:string}>, source: 'remote' }>}
 */
export async function listOpenAICompatibleModels({
  baseUrl,
  headers = {},
  wire,
  apiKey,
  timeoutMs = 15000,
  fetchImpl,
  registryFetchImpl,
  registryCachePath,
  registryCacheTtlMs,
  registryMissRefreshCooldownMs,
  registryNow,
  missRefreshCooldownMs,
  now,
  modelCatalog,
} = {}) {
  if (modelCatalog) {
    return listModelCatalogForChannel({
      baseUrl,
      wire,
      apiKey,
      timeoutMs,
      fetchImpl,
      registryFetchImpl,
      registryCachePath,
      registryCacheTtlMs,
      registryMissRefreshCooldownMs,
      registryNow,
      missRefreshCooldownMs,
      now,
      modelCatalog,
    });
  }
  const doFetch = fetchImpl || fetchWithConnectionRecovery;
  const rewritten = rewriteDeepSeekCatalogRequest({ baseUrl, wire, headers, apiKey });
  const root = rewritten.root;
  const catalogWire = rewritten.wire;
  if (!root) throw new Error('base_url_not_configured');

  const reqHeaders = { ...rewritten.headers };
  // GET 列模型无请求体,去掉只对 POST 有意义的 Content-Type,避免部分网关校验报错。
  for (const key of Object.keys(reqHeaders)) {
    if (key.toLowerCase() === 'content-type') delete reqHeaders[key];
  }

  let url;
  if (catalogWire === 'gemini') {
    url = `${root}/models${apiKey ? `?key=${encodeURIComponent(apiKey)}` : ''}`;
  } else if (catalogWire === 'anthropic-messages') {
    url = `${root}/v1/models`;
  } else {
    url = `${root}/models`;
  }

  const seen = new Set();
  const rows = new Map();
  const signal = AbortSignal.timeout(timeoutMs);
  let next = url;
  while (next) {
    if (seen.size >= 64 || seen.has(next)) throw new Error('models_pagination_invalid');
    seen.add(next);
    const res = await doFetch(next, { method: 'GET', headers: reqHeaders, signal });
    if (!res.ok) throw new Error(`models list failed: HTTP ${res.status}`);
    const data = await res.json();
    for (const model of normalizeApiModelList(data, catalogWire)) {
      if (isLikelyChatModel(model.id) && !rows.has(model.id)) rows.set(model.id, model);
    }
    next = '';
    const gemini = catalogWire === 'gemini';
    if (gemini ? data.nextPageToken : catalogWire === 'anthropic-messages' && data.has_more) {
      const cursor = gemini ? data.nextPageToken : (data.last_id ?? data.data?.at(-1)?.id);
      if (typeof cursor !== 'string' || !cursor.trim() || cursor.length > 4096) throw new Error('models_cursor_invalid');
      const page = new URL(url);
      page.searchParams.set(gemini ? 'pageToken' : 'after_id', cursor);
      next = page.href;
    }
  }
  const providerModels = sortNewestFirst([...rows.values()]);
  // A provider fetch mock should not accidentally become the registry transport too.
  // Production enrichment passes registryFetchImpl + registryCachePath (online refresh
  // with local disk cache merged over the bundled offline pricing catalog).
  const skipRegistry = Boolean(fetchImpl && !registryFetchImpl && !registryCachePath);
  const effectiveMissRefreshCooldownMs = registryMissRefreshCooldownMs ?? missRefreshCooldownMs;
  const effectiveNow = registryNow ?? now;
  const registryOptions = {
    fetchImpl: registryFetchImpl,
    cachePath: registryCachePath,
    ...(registryCacheTtlMs !== undefined ? { cacheTtlMs: registryCacheTtlMs } : {}),
    ...(effectiveNow !== undefined ? { now: effectiveNow } : {}),
  };
  let registry = skipRegistry
    ? new Map()
    : await fetchModelsDevRegistry(registryOptions);
  const referenceModels = catalogWire === 'gemini' && new URL(root).origin === 'https://generativelanguage.googleapis.com'
    ? providerModels.map(model => ({ ...model, ...geminiReferencePrice(model.id) }))
    : providerModels;
  if (
    !skipRegistry
    && typeof registryFetchImpl === 'function'
    && hasUnmatchedCatalogModels(referenceModels, registry, root)
  ) {
    const { registry: refreshedRegistry } = await refreshModelsDevRegistryOnMiss({
      ...registryOptions,
      ...(effectiveMissRefreshCooldownMs !== undefined
        ? { missRefreshCooldownMs: effectiveMissRefreshCooldownMs }
        : {}),
      fallbackRegistry: registry,
    });
    if (refreshedRegistry) registry = refreshedRegistry;
  }
  const models = enrichModelsWithRegistry(referenceModels, registry, root);
  return { models, source: 'remote' };
}

/**
 * 渠道感知的模型目录统一入口。
 *
 * - requestConfig.modelCatalog 存在(渠道声明了目录平面覆盖,如 DeepSeek):
 *   用覆盖的 wire/baseUrl/headers 拉远程目录。DeepSeek 失败原样抛错；
 *   其他渠道可使用显式 fallbackCatalog (保留 error 供诊断)。
 * - modelCatalog 不存在:与历史一致直接走 listOpenAICompatibleModels,
 *   失败原样抛错,不引入兜底。
 *
 * @param {{ baseUrl?: string, wire?: string, apiKey?: string, timeoutMs?: number,
 *           fetchImpl?: typeof fetch, registryFetchImpl?: typeof fetch,
 *           modelCatalog?: { channelId?: string, wire?: string, baseUrl?: string,
 *                            headers?: Record<string,string>,
 *                            fallbackCatalog?: Array<{id:string,label:string}> } }} requestConfig
 * @returns {Promise<{ models: Array<{id:string,label:string}>,
 *                     source: 'remote'|'fallback', error?: string }>}
 */
export async function listModelCatalogForChannel(requestConfig = {}) {
  const override = requestConfig.modelCatalog;
  if (!override) {
    return listOpenAICompatibleModels(requestConfig);
  }
  try {
    return await listOpenAICompatibleModels({
      ...requestConfig,
      wire: override.wire ?? requestConfig.wire,
      baseUrl: override.baseUrl ?? requestConfig.baseUrl,
      headers: override.headers ?? requestConfig.headers,
      modelCatalog: undefined,
    });
  } catch (error) {
    // DeepSeek's model IDs come exclusively from its remote catalog.
    if (override.channelId === 'deepseek') throw error;
    const fallbackCatalog = override.fallbackCatalog;
    if (!Array.isArray(fallbackCatalog) || fallbackCatalog.length === 0) {
      throw error;
    }
    return {
      models: fallbackCatalog.map((model) => ({ ...model })),
      source: 'fallback',
      error: error?.message || 'models_list_failed',
    };
  }
}

export {
  SUBSCRIPTION_CATALOG,
  FALLBACK_MODELS,
  DEFAULT_SUBSCRIPTION_MODEL,
  SUBSCRIPTION_MODEL_IDS,
  getSubscriptionModelMetadata,
  resolveSubscriptionContextWindow,
  isChatModel,
  isLikelyChatModel,
  normalizeApiModelList,
  isSubscriptionUsableModel,
  sortNewestFirst,
};
