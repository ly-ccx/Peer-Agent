import { bundledModelPricingCatalog } from '@peer-agent/protocol';

const MODELS_DEV_URL = 'https://models.dev/api.json';
const DEFAULT_CACHE_TTL_MS = 24 * 60 * 60 * 1000;
const DEFAULT_TIMEOUT_MS = 5000;

const PRICING_FIELDS = [
  'inputPrice',
  'outputPrice',
  'cacheReadPrice',
  'cacheWritePrice',
];

let cachedRegistry = null;
let cachedAt = 0;
let pendingRegistry = null;

function finiteNumber(value) {
  const number = typeof value === 'number' ? value : Number.NaN;
  return Number.isFinite(number) && number >= 0 ? number : undefined;
}

function normalizeModelId(value) {
  return typeof value === 'string' ? value.trim() : '';
}

/** Lowercase alphanumerics only — bridges gpt-5.4 / gpt5.4 / GPT_5_4 style ids. */
function canonicalizeModelId(value) {
  const normalized = normalizeModelId(value).toLowerCase();
  if (!normalized) return '';
  return normalized.replace(/[^a-z0-9]+/g, '');
}

/**
 * models.dev `reasoning_options` → Peer 思考档位声明。
 *
 * 上游形状: [{ type: 'effort', values: ['low','high','max'] }, { type: 'toggle' }, ...]
 * 返回 undefined 表示「上游未声明 effort 档位」——空声明不发明档位，
 * 由静态兜底表决定是否启用（协议开关 toggle/budget 不生成档位）。
 */
function reasoningEffortValuesFromOptions(options) {
  if (!Array.isArray(options)) return undefined;
  for (const option of options) {
    if (!option || typeof option !== 'object' || option.type !== 'effort') continue;
    const values = Array.isArray(option.values)
      ? option.values.map((value) => String(value).trim().toLowerCase()).filter(Boolean)
      : [];
    if (values.length) return values;
  }
  return undefined;
}

function normalizeModelsDevEntry(entry) {
  if (!entry || typeof entry !== 'object') return null;
  const id = normalizeModelId(entry.id);
  if (!id) return null;

  const inputModalities = Array.isArray(entry.modalities?.input)
    ? entry.modalities.input.map((item) => String(item).toLowerCase())
    : [];

  return {
    id,
    label: typeof entry.name === 'string' && entry.name.trim() ? entry.name.trim() : id,
    contextWindow: finiteNumber(entry.limit?.context),
    maxOutputTokens: finiteNumber(entry.limit?.output),
    supportsVision: inputModalities.includes('image'),
    supportsReasoning: typeof entry.reasoning === 'boolean' ? entry.reasoning : undefined,
    reasoningEffortValues: reasoningEffortValuesFromOptions(entry.reasoning_options),
    inputPrice: finiteNumber(entry.cost?.input),
    outputPrice: finiteNumber(entry.cost?.output),
    cacheReadPrice: finiteNumber(entry.cost?.cache_read),
    cacheWritePrice: finiteNumber(entry.cost?.cache_write),
  };
}

function indexEntry(index, key, entry) {
  const exact = normalizeModelId(key);
  if (exact && !index.has(exact)) index.set(exact, entry);
  const canonical = canonicalizeModelId(key);
  if (canonical && !index.has(canonical)) index.set(canonical, entry);
}

function buildModelsDevIndex(data) {
  const index = new Map();
  if (!data || typeof data !== 'object') return index;

  for (const provider of Object.values(data)) {
    if (!provider || typeof provider !== 'object' || !provider.models || typeof provider.models !== 'object') continue;
    for (const [key, rawEntry] of Object.entries(provider.models)) {
      const entry = normalizeModelsDevEntry(rawEntry);
      if (!entry) continue;
      // models.dev may expose the same exact model ID under several providers.
      // Keep the first registry entry for deterministic, exact-ID enrichment.
      indexEntry(index, entry.id, entry);
      indexEntry(index, key, entry);
    }
  }
  return index;
}

const domesticCatalogs = new Map([
  ['https://api.deepseek.com', 'deepseek'],
  ['https://open.bigmodel.cn', 'zhipuai'],
  ['https://api.moonshot.cn', 'moonshotai-cn'],
  ['https://api.kimi.com', 'moonshotai-cn'],
  ['https://dashscope.aliyuncs.com', 'alibaba-cn'],
]);
const directCatalogs = new Map([
  ...domesticCatalogs,
  ['https://api.openai.com', 'openai'],
  ['https://api.anthropic.com', 'anthropic'],
  ['https://generativelanguage.googleapis.com', 'google'],
  ['https://openrouter.ai', 'openrouter'],
  ['https://api.x.ai', 'xai'],
  ['https://api.z.ai', 'zai'],
  ['https://api.moonshot.ai', 'moonshotai'],
  ['https://dashscope-intl.aliyuncs.com', 'alibaba'],
]);
const domesticIds = new Set(domesticCatalogs.values());
const genericProviders = new Set(['openai','anthropic','google','xai','zai','moonshotai','alibaba']);
let bundledRegistry;

function offlineRegistry() {
  if (bundledRegistry) return bundledRegistry;
  bundledRegistry = new Map();
  const date = bundledModelPricingCatalog.catalogVersion.slice(0, 10);
  for (const row of bundledModelPricingCatalog.models) {
    const cny = row.cny?.findLast(rule => rule.effectiveFrom <= date && (!rule.effectiveUntil || date < rule.effectiveUntil));
    const rate = value => value === undefined ? undefined : finiteNumber(Number(typeof value === 'string' ? value : value.base));
    const prices = cny?.rates ?? row.reference;
    const fallback = {
      id: row.id, label: row.name ?? row.id, contextWindow: row.context, maxOutputTokens: row.maxOutput,
      supportsVision: row.vision, supportsReasoning: row.reasoning, reasoningEffortValues: row.effort,
      inputPrice: rate(prices?.input), outputPrice: rate(prices?.output),
      cacheReadPrice: rate(prices?.cacheRead), cacheWritePrice: rate(prices?.cacheWrite),
      currency: cny?.currency,
    };
    indexEntry(bundledRegistry, `${row.provider}/${row.id}`, fallback);
    if (genericProviders.has(row.provider)) indexEntry(bundledRegistry, row.id, fallback);
  }
  return bundledRegistry;
}

function catalogProvider(baseUrl) {
  if (!baseUrl) return undefined;
  try { return directCatalogs.get(new URL(baseUrl).origin); }
  catch { return undefined; }
}

function lookupModelsDevMetadata(registry, modelId, baseUrl) {
  if (!registry || typeof registry.get !== 'function') return undefined;
  const exact = normalizeModelId(modelId);
  if (!exact) return undefined;
  const provider = catalogProvider(baseUrl);
  if (provider) {
    const key = `${provider}/${exact}`;
    const scoped = registry.get(key) ?? registry.get(canonicalizeModelId(key));
    if (scoped || domesticIds.has(provider) && registry === bundledRegistry) return scoped;
  }
  if (registry.has(exact)) return registry.get(exact);
  const canonical = canonicalizeModelId(exact);
  if (canonical && registry.has(canonical)) return registry.get(canonical);
  return undefined;
}

async function fetchModelsDevRegistry({
  fetchImpl,
  timeoutMs = DEFAULT_TIMEOUT_MS,
  cacheTtlMs = DEFAULT_CACHE_TTL_MS,
  now = Date.now,
} = {}) {
  if (typeof fetchImpl !== 'function') return offlineRegistry();
  const timestamp = now();
  if (cachedRegistry && timestamp - cachedAt < cacheTtlMs) return cachedRegistry;
  if (pendingRegistry) return pendingRegistry;

  pendingRegistry = (async () => {
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), timeoutMs);
    try {
      const response = await fetchImpl(MODELS_DEV_URL, {
        headers: { accept: 'application/json' },
        signal: controller.signal,
      });
      if (!response.ok) throw new Error(`models.dev registry failed: HTTP ${response.status}`);
      const registry = buildModelsDevIndex(await response.json());
      cachedRegistry = registry;
      cachedAt = now();
      return registry;
    } catch {
      // Keep the bundled catalog available if an explicit transport fails.
      return cachedRegistry ?? offlineRegistry();
    } finally {
      clearTimeout(timeout);
      pendingRegistry = null;
    }
  })();

  return pendingRegistry;
}

function mergeDefinedFallback(primary, fallback) {
  const merged = { ...primary };
  for (const [key, value] of Object.entries(fallback ?? {})) {
    if (merged[key] === undefined && value !== undefined) merged[key] = value;
  }
  return merged;
}

function hasAnyPricing(source) {
  return PRICING_FIELDS.some((field) => source?.[field] !== undefined);
}

function resolvePricingSource(model, metadata, providerHasPricing) {
  if (providerHasPricing) return model.pricingSource;
  if (hasAnyPricing(model) || hasAnyPricing(metadata)) return 'models.dev-reference';
  return undefined;
}

function enrichModelsWithRegistry(models, registry, baseUrl) {
  return models.map((model) => {
    const modelId = model?.id ?? model?.model;
    const metadata = lookupModelsDevMetadata(registry, modelId, baseUrl);
    if (!metadata) return model;
    const providerHasMetadata = model.metadataSource === 'provider';
    const sourcesDiffer = metadata.currency && (model.currency ?? 'USD') !== metadata.currency && hasAnyPricing(model);
    const preservePricingGaps = sourcesDiffer || ['manual', 'gemini-official-reference'].includes(model.pricingSource);
    const providerHasPricing = preservePricingGaps || model.pricingSource === 'provider';
    const merged = mergeDefinedFallback(model, preservePricingGaps
      ? Object.fromEntries(Object.entries(metadata).filter(([key]) => !PRICING_FIELDS.includes(key) && key !== 'currency'))
      : metadata);
    // 思考档位声明是渠道/注册表二选一，不允许逐字段混合：
    // 渠道(provider)已声明时保持原值；否则整体采用注册表声明（含「空声明」语义）。
    // 未声明（两侧都无）时不写该字段，保持目录条目形状稳定。
    const effortSource = providerHasMetadata
      ? model
      : metadata;
    const effortValues = effortSource.reasoningEffortValues;
    const next = {
      ...merged,
      metadataSource: providerHasMetadata ? 'provider' : 'models.dev',
      pricingSource: resolvePricingSource(merged, metadata, providerHasPricing),
    };
    if (effortValues !== undefined) next.reasoningEffortValues = effortValues;
    return next;
  });
}

/**
 * Fill missing price fields on a saved provider/model record from models.dev.
 * Never overwrites existing finite prices (user-written or previously filled).
 * Also backfills missing reasoning effort values (reasoningEffortValues) from the
 * reference registry — never overwrites an explicit per-model declaration.
 * Returns { item, changed }.
 */
function fillMissingPricingFromRegistry(item, registry) {
  if (!item || typeof item !== 'object') return { item, changed: false };
  const modelId = item.model ?? item.id;
  const metadata = lookupModelsDevMetadata(registry, modelId, item.baseUrl);
  if (!metadata) return { item, changed: false };

  // Do not clobber prices the user explicitly marked as provider-owned.
  if (['manual', 'provider', 'gemini-official-reference'].includes(item.pricingSource)) return { item, changed: false };

  // Some provider adapters explicitly own cache semantics and remove unsupported
  // cache prices while normalizing their catalog records. Do not reintroduce those
  // fields from the reference registry or read -> backfill will never be idempotent.
  const skipCacheWrite = item.authMethod === 'oauth_chatgpt';

  let changed = false;
  const next = { ...item };
  const differentCurrency = (metadata.currency ?? 'USD') !== (item.currency ?? 'USD');
  if (differentCurrency && hasAnyPricing(metadata)) {
    if (item.currency && !item.pricingSource) return { item, changed: false };
    // Replace stale reference rates as a set when their currency changes.
    for (const field of PRICING_FIELDS) delete next[field];
    if (metadata.currency) next.currency = metadata.currency;
    else delete next.currency;
    changed = true;
  }
  for (const field of PRICING_FIELDS) {
    if (skipCacheWrite && field === 'cacheWritePrice') continue;
    if (next[field] === undefined && metadata[field] !== undefined) {
      next[field] = metadata[field];
      changed = true;
    }
  }
  // 思考档位声明回填：仅补缺失，不覆盖显式声明（与价格回填同口径）。
  if (next.reasoningEffortValues === undefined && metadata.reasoningEffortValues !== undefined) {
    next.reasoningEffortValues = metadata.reasoningEffortValues;
    changed = true;
  }

  if (!changed) return { item, changed: false };

  if (!next.pricingSource) next.pricingSource = 'models.dev-reference';
  if (!next.metadataSource) next.metadataSource = 'models.dev';
  next.metadataSyncedAt = new Date().toISOString();
  return { item: next, changed: true };
}

function resetModelsDevRegistryCacheForTests() {
  cachedRegistry = null;
  cachedAt = 0;
  pendingRegistry = null;
}

export {
  MODELS_DEV_URL,
  DEFAULT_CACHE_TTL_MS,
  PRICING_FIELDS,
  buildModelsDevIndex,
  canonicalizeModelId,
  enrichModelsWithRegistry,
  fetchModelsDevRegistry,
  fillMissingPricingFromRegistry,
  lookupModelsDevMetadata,
  normalizeModelsDevEntry,
  reasoningEffortValuesFromOptions,
  resetModelsDevRegistryCacheForTests,
};
