import { randomUUID } from 'node:crypto';
import { mkdir, readFile, rename, unlink, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { bundledModelPricingCatalog } from '@peer-agent/protocol';

const MODELS_DEV_URL = 'https://models.dev/api.json';
const DEFAULT_CACHE_TTL_MS = 24 * 60 * 60 * 1000;
const DEFAULT_MISS_REFRESH_COOLDOWN_MS = 10 * 60 * 1000;
const DEFAULT_TIMEOUT_MS = 5000;
const DISK_CACHE_SCHEMA_VERSION = 1;

const PRICING_FIELDS = [
  'inputPrice',
  'outputPrice',
  'cacheReadPrice',
  'cacheWritePrice',
];

const CAPABILITY_FIELDS = [
  'supportsVision',
  'supportsReasoning',
  'contextWindow',
  'maxOutputTokens',
];

const SCOPED_DOMESTIC_REGISTRY = Symbol('scopedDomesticRegistry');

const cachedRegistries = new Map();
const lastRemoteFetchAtByKey = new Map();
const pendingRegistries = new Map();

function normalizeCachePath(cachePath) {
  return typeof cachePath === 'string' && cachePath.trim()
    ? cachePath.trim()
    : null;
}

function normalizeRegistryUrl(url) {
  return typeof url === 'string' && url.trim()
    ? url.trim()
    : MODELS_DEV_URL;
}

function makeCacheKey(normalizedCachePath, normalizedUrl) {
  return `${normalizedCachePath ?? ''}\0${normalizedUrl}`;
}

function resolveModelsDevCachePath(dataHome) {
  if (typeof dataHome !== 'string' || !dataHome.trim()) return undefined;
  return path.join(dataHome.trim(), 'cache', 'models-dev-registry.json');
}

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

  const hasInputModalities = Array.isArray(entry.modalities?.input);
  const inputModalities = hasInputModalities
    ? entry.modalities.input.map((item) => String(item).toLowerCase())
    : [];

  return {
    id,
    label: typeof entry.name === 'string' && entry.name.trim() ? entry.name.trim() : id,
    contextWindow: finiteNumber(entry.limit?.context),
    maxOutputTokens: finiteNumber(entry.limit?.output),
    supportsVision: hasInputModalities ? inputModalities.includes('image') : undefined,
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
const genericProviders = new Set(['openai', 'anthropic', 'google', 'xai', 'zai', 'moonshotai', 'alibaba']);
let bundledRegistry;

function splitProviderEntries(data) {
  if (!data || typeof data !== 'object' || Array.isArray(data)) {
    return { generic: [], other: [] };
  }
  const generic = [];
  const other = [];
  for (const [rawProviderId, provider] of Object.entries(data)) {
    if (!provider || typeof provider !== 'object' || !provider.models || typeof provider.models !== 'object') {
      continue;
    }
    const providerId = normalizeModelId(rawProviderId).toLowerCase();
    if (!providerId) continue;
    const target = genericProviders.has(providerId) ? generic : other;
    target.push([providerId, provider.models]);
  }
  return { generic, other };
}

function buildModelsDevIndex(data) {
  const index = new Map();
  const { generic, other } = splitProviderEntries(data);

  for (const group of [generic, other]) {
    for (const [providerId, models] of group) {
      for (const [key, rawEntry] of Object.entries(models)) {
        const entry = normalizeModelsDevEntry(rawEntry);
        if (!entry) continue;
        // Always index provider-scoped keys (`provider/id` and `provider/key`),
        // then let primary official providers (genericProviders) claim unprefixed
        // IDs first so aggregator gateways like requesty/concentrate only fall back.
        indexEntry(index, `${providerId}/${entry.id}`, entry);
        indexEntry(index, `${providerId}/${key}`, entry);
        indexEntry(index, entry.id, entry);
        indexEntry(index, key, entry);
      }
    }
  }
  return index;
}

function offlineRegistry() {
  if (bundledRegistry) return bundledRegistry;
  bundledRegistry = new Map();
  bundledRegistry[SCOPED_DOMESTIC_REGISTRY] = true;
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

function stripPricing(entry) {
  return {
    ...entry,
    inputPrice: undefined,
    outputPrice: undefined,
    cacheReadPrice: undefined,
    cacheWritePrice: undefined,
    currency: undefined,
  };
}

function hasDomesticPrefix(key) {
  const slash = key.indexOf('/');
  if (slash <= 0) return false;
  return domesticIds.has(key.slice(0, slash).toLowerCase());
}

function mergeEntryWithOffline(base, incoming, { isDomestic }) {
  if (!base) {
    return isDomestic ? stripPricing(incoming) : incoming;
  }
  if (isDomestic) {
    // Domestic direct channels preserve bundled CNY currency & pricing;
    // online data may only backfill missing non-pricing metadata.
    const next = { ...base };
    if ((!next.label || next.label === next.id) && incoming.label && incoming.label !== incoming.id) {
      next.label = incoming.label;
    }
    for (const field of CAPABILITY_FIELDS) {
      if (next[field] === undefined && incoming[field] !== undefined) {
        next[field] = incoming[field];
      }
    }
    if (next.reasoningEffortValues === undefined && incoming.reasoningEffortValues !== undefined) {
      next.reasoningEffortValues = incoming.reasoningEffortValues;
    }
    return next;
  }
  const useIncomingPricing = hasAnyPricing(incoming);
  return {
    id: incoming.id || base.id,
    label: incoming.label && (incoming.label !== incoming.id || !base.label)
      ? incoming.label
      : base.label,
    contextWindow: incoming.contextWindow ?? base.contextWindow,
    maxOutputTokens: incoming.maxOutputTokens ?? base.maxOutputTokens,
    supportsVision: incoming.supportsVision ?? base.supportsVision,
    supportsReasoning: incoming.supportsReasoning ?? base.supportsReasoning,
    reasoningEffortValues: incoming.reasoningEffortValues ?? base.reasoningEffortValues,
    inputPrice: useIncomingPricing ? incoming.inputPrice : base.inputPrice,
    outputPrice: useIncomingPricing ? incoming.outputPrice : base.outputPrice,
    cacheReadPrice: useIncomingPricing ? incoming.cacheReadPrice : base.cacheReadPrice,
    cacheWritePrice: useIncomingPricing ? incoming.cacheWritePrice : base.cacheWritePrice,
    currency: useIncomingPricing ? incoming.currency : base.currency,
  };
}

function setMergedKey(merged, claimedOnline, key, incoming, { isDomestic, allowOverwriteBase }) {
  const exact = normalizeModelId(key);
  if (exact && !claimedOnline.has(exact)) {
    const existing = merged.get(exact);
    if (!existing || allowOverwriteBase) {
      merged.set(exact, mergeEntryWithOffline(existing, incoming, { isDomestic }));
      claimedOnline.add(exact);
    }
  }
  const canonical = canonicalizeModelId(key);
  if (canonical && !claimedOnline.has(canonical)) {
    const existing = merged.get(canonical);
    if (!existing || allowOverwriteBase) {
      merged.set(canonical, mergeEntryWithOffline(existing, incoming, { isDomestic }));
      claimedOnline.add(canonical);
    }
  }
}

function mergeOnlineDataWithOffline(data) {
  const base = offlineRegistry();
  const merged = new Map(base);
  merged[SCOPED_DOMESTIC_REGISTRY] = true;
  const { generic, other } = splitProviderEntries(data);
  const claimedOnline = new Set();

  for (const [providerId, models] of generic) {
    for (const [key, rawEntry] of Object.entries(models)) {
      const entry = normalizeModelsDevEntry(rawEntry);
      if (!entry) continue;
      setMergedKey(merged, claimedOnline, `${providerId}/${entry.id}`, entry, {
        isDomestic: false,
        allowOverwriteBase: true,
      });
      setMergedKey(merged, claimedOnline, `${providerId}/${key}`, entry, {
        isDomestic: false,
        allowOverwriteBase: true,
      });
      setMergedKey(merged, claimedOnline, entry.id, entry, {
        isDomestic: false,
        allowOverwriteBase: true,
      });
      setMergedKey(merged, claimedOnline, key, entry, {
        isDomestic: false,
        allowOverwriteBase: true,
      });
    }
  }

  for (const [providerId, models] of other) {
    const isDomestic = domesticIds.has(providerId);
    for (const [key, rawEntry] of Object.entries(models)) {
      const entry = normalizeModelsDevEntry(rawEntry);
      if (!entry) continue;
      setMergedKey(merged, claimedOnline, `${providerId}/${entry.id}`, entry, {
        isDomestic,
        allowOverwriteBase: true,
      });
      setMergedKey(merged, claimedOnline, `${providerId}/${key}`, entry, {
        isDomestic,
        allowOverwriteBase: true,
      });
      for (const unprefixed of [entry.id, key]) {
        const normalized = normalizeModelId(unprefixed);
        if (!normalized || hasDomesticPrefix(normalized)) continue;
        // Non-generic providers never overwrite domestic entries or provider-scoped
        // offline entries (such as openrouter's `openai/...` over bundled `openai/...`).
        const hasScopedPrefix = normalized.includes('/');
        setMergedKey(merged, claimedOnline, normalized, entry, {
          isDomestic,
          allowOverwriteBase: !isDomestic && !hasScopedPrefix,
        });
      }
    }
  }

  return merged;
}

function compactModelsDevEntry(entry) {
  if (!entry || typeof entry !== 'object') return null;
  const id = normalizeModelId(entry.id);
  if (!id) return null;
  const compact = { id };
  if (typeof entry.name === 'string' && entry.name.trim()) compact.name = entry.name.trim();
  if (Array.isArray(entry.modalities?.input)) {
    compact.modalities = { input: entry.modalities.input.map((item) => String(item)) };
  }
  const context = finiteNumber(entry.limit?.context);
  const output = finiteNumber(entry.limit?.output);
  if (context !== undefined || output !== undefined) {
    compact.limit = {
      ...(context !== undefined ? { context } : {}),
      ...(output !== undefined ? { output } : {}),
    };
  }
  if (typeof entry.reasoning === 'boolean') compact.reasoning = entry.reasoning;
  const effort = reasoningEffortValuesFromOptions(entry.reasoning_options);
  if (effort) compact.reasoning_options = [{ type: 'effort', values: effort }];
  const input = finiteNumber(entry.cost?.input);
  const outputCost = finiteNumber(entry.cost?.output);
  const cacheRead = finiteNumber(entry.cost?.cache_read);
  const cacheWrite = finiteNumber(entry.cost?.cache_write);
  if (
    input !== undefined
    || outputCost !== undefined
    || cacheRead !== undefined
    || cacheWrite !== undefined
  ) {
    compact.cost = {
      ...(input !== undefined ? { input } : {}),
      ...(outputCost !== undefined ? { output: outputCost } : {}),
      ...(cacheRead !== undefined ? { cache_read: cacheRead } : {}),
      ...(cacheWrite !== undefined ? { cache_write: cacheWrite } : {}),
    };
  }
  return compact;
}

function compactModelsDevPayload(rawData) {
  if (!rawData || typeof rawData !== 'object' || Array.isArray(rawData)) return null;
  const compacted = {};
  for (const [providerId, provider] of Object.entries(rawData)) {
    if (!provider || typeof provider !== 'object' || !provider.models || typeof provider.models !== 'object') {
      continue;
    }
    const models = {};
    for (const [key, rawEntry] of Object.entries(provider.models)) {
      const compact = compactModelsDevEntry(rawEntry);
      if (compact) models[key] = compact;
    }
    if (Object.keys(models).length > 0) {
      compacted[providerId] = { models };
    }
  }
  return compacted;
}

function isFresh(fetchedAt, timestamp, cacheTtlMs) {
  return Number.isFinite(fetchedAt)
    && Number.isFinite(cacheTtlMs)
    && cacheTtlMs > 0
    && timestamp - fetchedAt < cacheTtlMs;
}

function isWithinMissRefreshCooldown(lastFetchAt, timestamp, cooldownMs) {
  if (!Number.isFinite(lastFetchAt)) return false;
  if (!Number.isFinite(cooldownMs) || cooldownMs <= 0) return false;
  const elapsed = timestamp - lastFetchAt;
  return elapsed >= 0 && elapsed < cooldownMs;
}

async function readDiskCache(cachePath) {
  if (!cachePath) return null;
  try {
    const raw = await readFile(cachePath, 'utf8');
    const parsed = JSON.parse(raw);
    if (
      !parsed
      || typeof parsed !== 'object'
      || parsed.schemaVersion !== DISK_CACHE_SCHEMA_VERSION
      || typeof parsed.fetchedAt !== 'number'
      || !Number.isFinite(parsed.fetchedAt)
      || !parsed.data
      || typeof parsed.data !== 'object'
      || Array.isArray(parsed.data)
    ) {
      return null;
    }
    return { fetchedAt: parsed.fetchedAt, data: parsed.data };
  } catch {
    return null;
  }
}

async function writeDiskCache(cachePath, fetchedAt, data) {
  if (!cachePath) return;
  const dir = path.dirname(cachePath);
  const tmpPath = path.join(
    dir,
    `.${path.basename(cachePath)}.${process.pid}.${randomUUID()}.tmp`,
  );
  try {
    await mkdir(dir, { recursive: true });
    const payload = JSON.stringify({
      schemaVersion: DISK_CACHE_SCHEMA_VERSION,
      fetchedAt,
      data,
    });
    await writeFile(tmpPath, payload, 'utf8');
    await rename(tmpPath, cachePath);
  } catch {
    await unlink(tmpPath).catch(() => {});
  }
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
    if (scoped || (domesticIds.has(provider) && registry[SCOPED_DOMESTIC_REGISTRY])) return scoped;
  }
  if (registry.has(exact)) return registry.get(exact);
  const canonical = canonicalizeModelId(exact);
  if (canonical && registry.has(canonical)) return registry.get(canonical);
  return undefined;
}

async function resolveFallbackRegistry(cacheKey, normalizedCachePath, diskCache, fallbackRegistry) {
  const cached = cachedRegistries.get(cacheKey);
  if (cached?.registry && (!diskCache || cached.fetchedAt >= diskCache.fetchedAt)) {
    return cached.registry;
  }
  if (diskCache) return mergeOnlineDataWithOffline(diskCache.data);
  if (normalizedCachePath) {
    const lateDiskCache = await readDiskCache(normalizedCachePath);
    if (lateDiskCache) return mergeOnlineDataWithOffline(lateDiskCache.data);
  }
  if (fallbackRegistry) return fallbackRegistry;
  return offlineRegistry();
}

async function executeModelsDevFetch({
  fetchImpl,
  cachePath,
  url = MODELS_DEV_URL,
  timeoutMs = DEFAULT_TIMEOUT_MS,
  cacheTtlMs = DEFAULT_CACHE_TTL_MS,
  forceRefresh = false,
  missRefreshCooldownMs,
  now = Date.now,
  fallbackRegistry,
} = {}) {
  const normalizedCachePath = normalizeCachePath(cachePath);
  const normalizedUrl = normalizeRegistryUrl(url);
  const hasFetch = typeof fetchImpl === 'function';

  // Unit-test isolation: when neither fetchImpl nor a cachePath is provided,
  // return the bundled offline catalog without performing network I/O.
  if (!hasFetch && !normalizedCachePath) {
    return { registry: fallbackRegistry ?? offlineRegistry(), refreshed: false };
  }

  const cacheKey = makeCacheKey(normalizedCachePath, normalizedUrl);

  if (!forceRefresh) {
    const cached = cachedRegistries.get(cacheKey);
    if (cached && isFresh(cached.fetchedAt, now(), cacheTtlMs)) {
      return { registry: cached.registry, refreshed: false };
    }
    const existingPending = pendingRegistries.get(cacheKey);
    if (existingPending) return existingPending.promise;
  } else {
    if (!hasFetch) {
      const registry = await resolveFallbackRegistry(cacheKey, normalizedCachePath, null, fallbackRegistry);
      return { registry, refreshed: false };
    }
    const existingPending = pendingRegistries.get(cacheKey);
    if (existingPending) {
      if (existingPending.forceRefresh) return existingPending.promise;
      const settled = await existingPending.promise;
      const activeForcePending = pendingRegistries.get(cacheKey);
      if (activeForcePending?.forceRefresh) return activeForcePending.promise;
      if (
        missRefreshCooldownMs !== undefined
        && isWithinMissRefreshCooldown(lastRemoteFetchAtByKey.get(cacheKey), now(), missRefreshCooldownMs)
      ) {
        return { registry: settled.registry, refreshed: settled.refreshed };
      }
    }
    if (
      missRefreshCooldownMs !== undefined
      && isWithinMissRefreshCooldown(lastRemoteFetchAtByKey.get(cacheKey), now(), missRefreshCooldownMs)
    ) {
      const cached = cachedRegistries.get(cacheKey);
      const registry = cached?.registry
        ?? fallbackRegistry
        ?? await resolveFallbackRegistry(cacheKey, normalizedCachePath, null, fallbackRegistry);
      return { registry, refreshed: false };
    }
  }

  const task = (async () => {
    let diskCache = null;
    try {
      if (!forceRefresh) {
        diskCache = normalizedCachePath ? await readDiskCache(normalizedCachePath) : null;
        if (diskCache && isFresh(diskCache.fetchedAt, now(), cacheTtlMs)) {
          const merged = mergeOnlineDataWithOffline(diskCache.data);
          cachedRegistries.set(cacheKey, { registry: merged, fetchedAt: diskCache.fetchedAt });
          return { registry: merged, refreshed: false };
        }

        if (!hasFetch) {
          return {
            registry: diskCache ? mergeOnlineDataWithOffline(diskCache.data) : offlineRegistry(),
            refreshed: false,
          };
        }
      }

      const attemptAt = now();
      lastRemoteFetchAtByKey.set(cacheKey, attemptAt);

      const controller = new AbortController();
      const timeout = setTimeout(() => controller.abort(), timeoutMs);
      timeout.unref?.();
      try {
        const response = await fetchImpl(normalizedUrl, {
          headers: { accept: 'application/json' },
          signal: controller.signal,
        });
        if (!response.ok) throw new Error(`models.dev registry failed: HTTP ${response.status}`);
        const rawData = await response.json();
        const compacted = compactModelsDevPayload(rawData);
        if (!compacted) throw new Error('models.dev registry payload invalid');
        const fetchedAt = now();
        const merged = mergeOnlineDataWithOffline(compacted);
        if (normalizedCachePath) {
          await writeDiskCache(normalizedCachePath, fetchedAt, compacted);
        }
        cachedRegistries.set(cacheKey, { registry: merged, fetchedAt });
        lastRemoteFetchAtByKey.set(cacheKey, fetchedAt);
        return { registry: merged, refreshed: true };
      } catch {
        // Keep existing memory/disk cache merged over bundled catalog available on failure.
        const registry = await resolveFallbackRegistry(
          cacheKey,
          normalizedCachePath,
          diskCache,
          fallbackRegistry,
        );
        return { registry, refreshed: false };
      } finally {
        clearTimeout(timeout);
      }
    } finally {
      if (pendingRegistries.get(cacheKey)?.promise === task) {
        pendingRegistries.delete(cacheKey);
      }
    }
  })();

  pendingRegistries.set(cacheKey, { promise: task, forceRefresh });
  return task;
}

async function fetchModelsDevRegistry({
  fetchImpl,
  cachePath,
  url = MODELS_DEV_URL,
  timeoutMs = DEFAULT_TIMEOUT_MS,
  cacheTtlMs = DEFAULT_CACHE_TTL_MS,
  forceRefresh = false,
  missRefreshCooldownMs,
  now = Date.now,
} = {}) {
  const { registry } = await executeModelsDevFetch({
    fetchImpl,
    cachePath,
    url,
    timeoutMs,
    cacheTtlMs,
    forceRefresh,
    missRefreshCooldownMs,
    now,
  });
  return registry;
}

/**
 * Trigger a cooldown-gated remote models.dev refresh on cache miss while inside the 24h TTL.
 * Bypasses the 24h TTL when no remote request has been made for this cacheKey yet or when
 * at least `missRefreshCooldownMs` has elapsed since the last remote request attempt.
 * Returns `{ registry, refreshed }`.
 */
async function refreshModelsDevRegistryOnMiss({
  fetchImpl,
  cachePath,
  url = MODELS_DEV_URL,
  timeoutMs = DEFAULT_TIMEOUT_MS,
  cacheTtlMs = DEFAULT_CACHE_TTL_MS,
  missRefreshCooldownMs = DEFAULT_MISS_REFRESH_COOLDOWN_MS,
  now = Date.now,
  fallbackRegistry,
} = {}) {
  return executeModelsDevFetch({
    fetchImpl,
    cachePath,
    url,
    timeoutMs,
    cacheTtlMs,
    forceRefresh: true,
    missRefreshCooldownMs,
    now,
    fallbackRegistry,
  });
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
    else delete next.reasoningEffortValues;
    return next;
  });
}

function resolveBackfillPolicy(item) {
  const skipPricing = ['manual', 'provider', 'gemini-official-reference'].includes(item.pricingSource);
  const skipCapabilities = item.authMethod === 'oauth_chatgpt'
    || ['manual', 'provider'].includes(item.metadataSource)
    || item.pricingSource === 'provider';

  // Some provider adapters explicitly own cache semantics and remove unsupported
  // cache prices while normalizing their catalog records. Do not reintroduce those
  // fields from the reference registry or read -> backfill will never be idempotent.
  const skipCacheWrite = item.authMethod === 'oauth_chatgpt';
  return { skipPricing, skipCapabilities, skipCacheWrite };
}

function canBackfillFromRegistry(item) {
  if (!item || typeof item !== 'object') return false;
  if (!normalizeModelId(item.model ?? item.id)) return false;
  const { skipPricing, skipCapabilities, skipCacheWrite } = resolveBackfillPolicy(item);
  if (skipPricing && skipCapabilities) return false;
  if (!skipPricing) {
    const hasMissingPrice = PRICING_FIELDS.some(
      (field) => !(skipCacheWrite && field === 'cacheWritePrice') && item[field] === undefined,
    );
    if (hasMissingPrice) return true;
  }
  if (!skipCapabilities) {
    const hasMissingCapability = CAPABILITY_FIELDS.some((field) => item[field] === undefined)
      || item.reasoningEffortValues === undefined;
    if (hasMissingCapability) return true;
  }
  return false;
}

/**
 * Fill missing price and capability/window fields on a saved provider/model record from models.dev.
 * Never overwrites existing finite prices, booleans, window limits, or explicit declarations.
 * Respects provider/manual ownership and ChatGPT subscription boundaries.
 * Returns { item, changed }.
 */
function fillMissingPricingFromRegistry(item, registry) {
  if (!item || typeof item !== 'object') return { item, changed: false };
  const modelId = item.model ?? item.id;
  const metadata = lookupModelsDevMetadata(registry, modelId, item.baseUrl);
  if (!metadata) return { item, changed: false };

  const { skipPricing, skipCapabilities, skipCacheWrite } = resolveBackfillPolicy(item);

  let pricingChanged = false;
  let capabilityChanged = false;
  const next = { ...item };

  if (!skipPricing) {
    const differentCurrency = (metadata.currency ?? 'USD') !== (item.currency ?? 'USD');
    let skipPriceBackfillForCurrency = false;
    if (differentCurrency && hasAnyPricing(metadata)) {
      if (item.currency && !item.pricingSource) {
        skipPriceBackfillForCurrency = true;
      } else {
        // Replace stale reference rates as a set when their currency changes.
        for (const field of PRICING_FIELDS) delete next[field];
        if (metadata.currency) next.currency = metadata.currency;
        else delete next.currency;
        pricingChanged = true;
      }
    }
    if (!skipPriceBackfillForCurrency) {
      for (const field of PRICING_FIELDS) {
        if (skipCacheWrite && field === 'cacheWritePrice') continue;
        if (next[field] === undefined && metadata[field] !== undefined) {
          next[field] = metadata[field];
          pricingChanged = true;
        }
      }
    }
  }

  if (!skipCapabilities) {
    for (const field of CAPABILITY_FIELDS) {
      if (next[field] === undefined && metadata[field] !== undefined) {
        next[field] = metadata[field];
        capabilityChanged = true;
      }
    }
    // 思考档位声明回填：仅补缺失，不覆盖显式声明。
    if (next.reasoningEffortValues === undefined && metadata.reasoningEffortValues !== undefined) {
      next.reasoningEffortValues = [...metadata.reasoningEffortValues];
      capabilityChanged = true;
    }
  }

  const changed = pricingChanged || capabilityChanged;
  if (!changed) return { item, changed: false };

  if (pricingChanged && !next.pricingSource) next.pricingSource = 'models.dev-reference';
  if (!next.metadataSource) next.metadataSource = 'models.dev';
  next.metadataSyncedAt = new Date().toISOString();
  return { item: next, changed: true };
}

function resetModelsDevRegistryCacheForTests() {
  cachedRegistries.clear();
  lastRemoteFetchAtByKey.clear();
  pendingRegistries.clear();
}

export {
  MODELS_DEV_URL,
  DEFAULT_CACHE_TTL_MS,
  DEFAULT_MISS_REFRESH_COOLDOWN_MS,
  PRICING_FIELDS,
  CAPABILITY_FIELDS,
  buildModelsDevIndex,
  canBackfillFromRegistry,
  canonicalizeModelId,
  enrichModelsWithRegistry,
  fetchModelsDevRegistry,
  fillMissingPricingFromRegistry,
  lookupModelsDevMetadata,
  normalizeModelsDevEntry,
  reasoningEffortValuesFromOptions,
  refreshModelsDevRegistryOnMiss,
  resetModelsDevRegistryCacheForTests,
  resolveModelsDevCachePath,
};
