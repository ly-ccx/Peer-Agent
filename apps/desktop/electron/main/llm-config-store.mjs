import { classifyGemini429 } from './gemini-error.mjs';
import electron from 'electron';
import { createPredictionCredentialResolver } from './input-prediction/credential-resolver.mjs';
import { randomUUID, timingSafeEqual } from 'node:crypto';
import { modelReasoningLevels } from '@peer-agent/protocol';
import { readModelConfigFile, replaceModelConfigFile, withModelConfigLock, modelConfigBinding, retiredModelConfigCode } from './host-runtime/storage.mjs';
import {
  modelApiKeyCredentialKey,
  modelOauthCredentialKey,
  readModelOAuthTokens,
  refreshModelOAuthTokens,
} from '@peer-agent/credential-helper';
import { getDataHome, pathOf } from './data-store.mjs';
import { createDesktopModelCredentialClient } from './model-credential-client.mjs';
import { createAccountUsageRevisions } from './account-usage-revision.mjs';
import {
  deriveOAuthStatus,
  enrichTestResultWithDiagnostics,
  resolveSubscriptionTestResult,
} from './provider-connectivity.mjs';
import {
  DEFAULT_SUBSCRIPTION_MODEL,
  SUBSCRIPTION_CATALOG,
  getSubscriptionModelMetadata,
} from './provider-adapters/openai-model-catalog.mjs';
import {
  CHATGPT_SUBSCRIPTION_BASE_URL,
  CHATGPT_SUBSCRIPTION_NAME,
  DEEPSEEK_ANTHROPIC_BASE_URL,
  defaultsForChannel,
  inferChannelId,
  legacyProviderForWire,
  resolveChannel,
  resolveModelCatalogRequestConfig,
  resolveServiceTemplateId,
  validateCustomHeaders,
} from './provider-channels.mjs';
import { resolveSubscriptionContextWindow } from './provider-adapters/openai-model-catalog.mjs';
import {
  OPENAI_COMPLETION_TOKEN_PROBE,
  adaptOpenAIChatParamRejection,
  usesMaxCompletionTokens,
} from './provider-encoders/openai-completion-tokens.mjs';
import {
  canBackfillFromRegistry,
  fetchModelsDevRegistry,
  fillMissingPricingFromRegistry,
  lookupModelsDevMetadata,
  refreshModelsDevRegistryOnMiss,
} from './provider-adapters/models-dev-registry.mjs';
import { fetchWithConnectionRecovery } from './provider-transports/recovering-fetch.mjs';

const { safeStorage } = electron;
const LEGACY_OAUTH_CLIENT_FIELDS = ['oauthClientId', 'oauthClientSecret', 'oauthClientSecretConfigured'];

function hasLegacyWireOverride(item) {
  if (item.wireOverride === undefined) return false;
  return isOAuthAuthMethod(item.authMethod) || (
    (item.channelId || inferChannelId(item)) === 'deepseek'
    && ['openai-chat', 'openai-responses'].includes(item.wireOverride)
  );
}

function decryptLegacySecret(stored) {
  if (!stored || !stored.data) return '';
  if (!stored.encrypted) return String(stored.data);
  if (!safeStorage?.isEncryptionAvailable?.()) {
    throw new Error('legacy_safe_storage_unavailable');
  }
  try {
    return safeStorage.decryptString(Buffer.from(stored.data, 'base64'));
  } catch {
    throw new Error('legacy_safe_storage_decrypt_failed');
  }
}

function secretsEqual(left, right) {
  const leftBuffer = Buffer.from(String(left || ''), 'utf8');
  const rightBuffer = Buffer.from(String(right || ''), 'utf8');
  return leftBuffer.length === rightBuffer.length && timingSafeEqual(leftBuffer, rightBuffer);
}

function maskApiKey(key) {
  if (!key) return '';
  if (key.length <= 8) return '****';
  return key.slice(0, 4) + '...' + key.slice(-4);
}

// 为复制出的副本生成不重名的名称：中文用「副本」后缀，英文用「(Copy)」后缀，
// 已存在同名时智能追加序号(副本、副本 2、副本 3…)。复制副本时先剥离已有后缀，
// 避免「x 副本 副本」叠加。
function nextCopyName(rawName, existingNames) {
  const taken = new Set((existingNames || []).map((n) => String(n)));
  const name = String(rawName || '').trim() || 'Untitled';
  const isCJK = /[\u4e00-\u9fff]/.test(name);
  if (isCJK) {
    const base = name.replace(/\s*副本(\s*\d+)?$/, '').trim() || name;
    let candidate = `${base} 副本`;
    let n = 2;
    while (taken.has(candidate)) {
      candidate = `${base} 副本 ${n}`;
      n += 1;
    }
    return candidate;
  }
  const base = name.replace(/\s*\(Copy(\s*\d+)?\)$/i, '').trim() || name;
  let candidate = `${base} (Copy)`;
  let n = 2;
  while (taken.has(candidate)) {
    candidate = `${base} (Copy ${n})`;
    n += 1;
  }
  return candidate;
}

const PROVIDER_DEFAULTS = {
  openai: { baseUrl: 'https://api.openai.com/v1', model: 'gpt-4o' },
  anthropic: { baseUrl: 'https://api.anthropic.com', model: 'claude-sonnet-4-20250514' },
};

// 为同渠道内复制的模型生成不冲突的 model id：base-copy / base-copy-2 ...
function nextCopyModelId(baseModel, existingModels) {
  const base = String(baseModel || '').trim() || 'model';
  const taken = new Set((existingModels || []).map((m) => String(m || '').trim()).filter(Boolean));
  let candidate = `${base}-copy`;
  if (!taken.has(candidate)) return candidate;
  let n = 2;
  while (taken.has(`${base}-copy-${n}`)) n += 1;
  return `${base}-copy-${n}`;
}


function parseLegacyTokens(stored, decryptSecret = decryptLegacySecret) {
  const raw = decryptSecret(stored);
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? parsed : null;
  } catch {
    throw new Error('legacy_oauth_tokens_invalid');
  }
}

// 仅从非敏感元数据推导列表状态，避免渲染时访问平台安全存储。
function oauthStatusOf(item) {
  if (!isOAuthAuthMethod(item.authMethod)) return undefined;
  if (!item.oauthConfigured) return { status: 'disconnected' };
  return deriveOAuthStatus({
    access: 'configured',
    expires: typeof item.oauthExpires === 'number' ? item.oauthExpires : undefined,
    accountId: item.oauthAccountId,
  });
}

function normalizeModelOptionValues(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const normalized = {};
  for (const [key, optionValue] of Object.entries(value)) {
    if (!key || !['string', 'number', 'boolean'].includes(typeof optionValue)) continue;
    if (typeof optionValue === 'number' && !Number.isFinite(optionValue)) continue;
    normalized[key] = optionValue;
  }
  return Object.keys(normalized).length > 0 ? normalized : undefined;
}

function normalizeModelOptions(value) {
  if (!Array.isArray(value)) return undefined;
  const normalized = value.filter((definition) => (
    definition
    && typeof definition === 'object'
    && typeof definition.id === 'string'
    && definition.id.trim()
    && definition.kind === 'select'
    && Array.isArray(definition.choices)
  ));
  return normalized.length > 0 ? normalized : undefined;
}

function normalizeAuthMethod(value) {
  if (value === 'oauth_chatgpt') return 'oauth_chatgpt';
  if (value === 'oauth_grok') return 'oauth_grok';
  return 'api_key';
}

function isOAuthAuthMethod(value) {
  return value === 'oauth_chatgpt' || value === 'oauth_grok';
}

const MODEL_PRICE_FIELDS = [
  'inputPrice', 'outputPrice', 'cacheWritePrice', 'cacheReadPrice', 'currency',
  'longContextInputThreshold', 'longContextInputPrice', 'longContextOutputPrice', 'longContextCacheReadPrice',
];

function validSubscriptionId(id) {
  return typeof id === 'string' && /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/.test(id) && !id.includes('..');
}

function applyExplicitModelMetadataPatch(item, patch) {
  const keepManualPricing = item.pricingSource === 'manual' && patch.pricingSource !== 'manual';
  if (patch.modelLabel !== undefined) {
    const modelLabel = String(patch.modelLabel || '').trim();
    if (modelLabel) item.modelLabel = modelLabel;
    else delete item.modelLabel;
  }
  if (patch.metadataSource !== undefined) {
    const source = String(patch.metadataSource || '').trim();
    if (['remote', 'models.dev', 'builtin', 'local', 'manual'].includes(source)) item.metadataSource = source;
    else delete item.metadataSource;
  }
  if (!keepManualPricing && patch.pricingSource !== undefined) {
    const source = String(patch.pricingSource || '').trim();
    if (['manual', 'provider', 'models.dev-reference', 'gemini-official-reference'].includes(source)) item.pricingSource = source;
    else delete item.pricingSource;
  }
  if (patch.metadataSyncedAt !== undefined) {
    const syncedAt = String(patch.metadataSyncedAt || '').trim();
    if (syncedAt) item.metadataSyncedAt = syncedAt;
    else delete item.metadataSyncedAt;
  }
  // 思考档位声明（同步落库）：undefined 不动现有值；空数组/非数组清除；
  // 非空数组归一化后落库，供运行时档位链路消费（同步声明优先于静态兜底表）。
  if (patch.reasoningEffortValues !== undefined) {
    if (Array.isArray(patch.reasoningEffortValues)) {
      const values = patch.reasoningEffortValues
        .map((value) => String(value).trim().toLowerCase())
        .filter(Boolean);
      if (values.length) item.reasoningEffortValues = values;
      else delete item.reasoningEffortValues;
    } else {
      delete item.reasoningEffortValues;
    }
  }
  const optionalFields = [
    'contextWindow',
    'maxOutputTokens',
    ...MODEL_PRICE_FIELDS,
    'reasoningParamStyle',
    'reasoningDefaultEffort',
    'reasoningEffortMap',
    'supportsPromptCaching',
    'supportsVision',
    'supportsReasoning',
  ];
  for (const field of optionalFields) {
    if (patch[field] === undefined || (keepManualPricing && MODEL_PRICE_FIELDS.includes(field))) continue;
    if (patch[field] === null || patch[field] === '' || field === 'currency' && !['USD', 'CNY'].includes(patch[field])) delete item[field];
    else item[field] = patch[field];
  }
}

export function createLlmConfigStore({
  configFile = pathOf('llmProviders'),
  credentialClient: providedCredentialClient,
  credentialDataHome,
  invalidateCatalog = () => {},
  legacySecretDecryptor = decryptLegacySecret,
  providerFetch = fetchWithConnectionRecovery,
} = {}) {
  let productionCredentialClient;
  let warnedMigrationBusy = false;
  const accountUsageRevisions = createAccountUsageRevisions();
  function credentials() {
    if (providedCredentialClient) return providedCredentialClient;
    productionCredentialClient ??= createDesktopModelCredentialClient({
      dataHome: credentialDataHome || getDataHome(),
    });
    return productionCredentialClient;
  }

  function groupKey(item) {
    return String(item?.groupId || item?.id || '').trim();
  }

  function readApiKey(item) {
    const key = groupKey(item);
    return key ? credentials().getSecret(modelApiKeyCredentialKey(key)) || '' : '';
  }

  function readOAuthTokens(item) {
    const key = groupKey(item);
    if (!key) return null;
    return readModelOAuthTokens(credentials(), modelOauthCredentialKey(key));
  }

  // Best-effort post-commit hint sync: keeps llm-providers.json oauthStatus in sync
  // with Vault tokens without ever failing or rolling back an already-committed refresh.
  function syncOAuthMetadataHints(id, expectedBinding, tokens) {
    if (!tokens?.access) return false;
    try {
      return withModelConfigLock(configFile, () => {
        const { items } = readAndMigrateLocked();
        const matches = items.filter((entry) => entry.id === id);
        if (
          matches.length !== 1
          || matches[0].enabled === false
          || modelConfigBinding(matches[0]) !== expectedBinding
        ) {
          return false;
        }
        const current = matches[0];
        const groupId = groupKey(current);
        const tokenExpires = typeof tokens.expires === 'number' ? tokens.expires : undefined;
        const currentExpires = typeof current.oauthExpires === 'number' ? current.oauthExpires : undefined;
        const nextExpires = tokenExpires !== undefined
          ? (currentExpires !== undefined ? Math.max(tokenExpires, currentExpires) : tokenExpires)
          : currentExpires;
        const nextAccountId = tokens.accountId ? String(tokens.accountId) : current.oauthAccountId;
        const groupItems = items.filter((entry) => groupKey(entry) === groupId);
        const changed = groupItems.some((entry) => (
          entry.oauthConfigured !== true
          || entry.oauthExpires !== nextExpires
          || entry.oauthAccountId !== nextAccountId
        ));
        if (!changed) return false;
        syncGroupSecretMetadata(items, groupId, {
          oauthConfigured: true,
          oauthExpires: nextExpires,
          oauthAccountId: nextAccountId,
        });
        writeAll(items);
        return true;
      });
    } catch {
      return false;
    }
  }

  // Automatic renewal owns only its Vault generation. Configuration hints may
  // lag; a metadata failure must never restore an already-consumed refresh token.
  async function refreshOAuthTokens(id, tokens, refresh, options = {}) {
    const item = readAll().find((entry) => entry.id === id);
    if (!item || !isOAuthAuthMethod(item.authMethod)) throw new Error('credential_oauth_configuration_changed');
    const original = modelConfigBinding(item);
    const validate = () => {
      const matches = readAll().filter((entry) => entry.id === id);
      if (matches.length !== 1 || matches[0].enabled === false || modelConfigBinding(matches[0]) !== original) {
        throw new Error('credential_oauth_configuration_changed');
      }
    };
    const result = await refreshModelOAuthTokens({
      client: credentials(), key: modelOauthCredentialKey(groupKey(item)),
      authMethod: item.authMethod, tokens, refresh, validate, force: options.force === true,
      withConfiguration: action => withModelConfigLock(configFile, action),
    });
    syncOAuthMetadataHints(id, original, result.tokens);
    return result;
  }

  function writeVerifiedSecret(key, secret) {
    if (!secret) {
      credentials().deleteSecret(key);
      if (credentials().getSecret(key) !== null) {
        throw new Error('credential_delete_verify_failed');
      }
      return;
    }
    credentials().setSecret(key, secret);
    const verify = key.endsWith('/oauth-tokens') && hasRefreshIntent(secret)
      ? rawOAuthSecret(key.slice('model/'.length, -'/oauth-tokens'.length)) : credentials().getSecret(key);
    if (!secretsEqual(secret, verify)) throw new Error('credential_migration_verify_failed');
  }

  function setGroupApiKey(groupId, value) {
    writeVerifiedSecret(modelApiKeyCredentialKey(groupId), String(value || ''));
  }

  function setGroupOAuthTokens(groupId, tokens) {
    const serialized = tokens ? JSON.stringify(tokens) : '';
    writeVerifiedSecret(modelOauthCredentialKey(groupId), serialized);
  }

  function removeGroupSecrets(groupId) {
    if (!groupId) return;
    writeVerifiedSecret(modelApiKeyCredentialKey(groupId), '');
    writeVerifiedSecret(modelOauthCredentialKey(groupId), '');
  }

  function syncGroupSecretMetadata(items, groupId, metadata) {
    for (const item of items) {
      if (groupKey(item) !== groupId) continue;
      Object.assign(item, metadata);
    }
  }

  function snapshotGroupSecrets(groupId) {
    return {
      apiKey: credentials().getSecret(modelApiKeyCredentialKey(groupId)),
      oauthTokens: rawOAuthSecret(groupId),
    };
  }
  function rawOAuthSecret(groupId) {
    const client = credentials();
    const key = modelOauthCredentialKey(groupId);
    return typeof client.supportsModelOAuthCas === 'function' && client.supportsModelOAuthCas()
      ? client.getSnapshot(key).secret : client.getSecret(key);
  }
  function hasRefreshIntent(raw) {
    if (!raw) return false;
    try {
      const value = JSON.parse(raw);
      return Boolean(value && typeof value === 'object' && Object.hasOwn(value, 'peerModelRefresh'));
    } catch {
      return false;
    }
  }

  function restoreGroupSecrets(groupId, snapshot) {
    writeVerifiedSecret(modelApiKeyCredentialKey(groupId), snapshot.apiKey || '');
    writeVerifiedSecret(modelOauthCredentialKey(groupId), snapshot.oauthTokens || '');
  }

  function withGroupSecretTransaction(groupId, mutateSecrets, writeMetadata, options = {}) {
    const snapshot = snapshotGroupSecrets(groupId);
    if (options.denyPendingOAuth && hasRefreshIntent(snapshot.oauthTokens)) throw new Error('credential_oauth_refresh_pending');
    try {
      mutateSecrets();
      const next = snapshotGroupSecrets(groupId);
      if (snapshot.apiKey !== next.apiKey || snapshot.oauthTokens !== next.oauthTokens) accountUsageRevisions.invalidate(groupId);
      return writeMetadata();
    } catch (error) {
      // Metadata may already be durable. Never restore older credentials on an
      // uncertain configuration commit; reconcile the actual Store/Vault first.
      if (error?.message === 'model_config_commit_unknown') throw error;
      try {
        restoreGroupSecrets(groupId, snapshot);
      } catch (rollbackError) {
        throw new AggregateError(
          [error, rollbackError],
          'credential_transaction_rollback_failed',
        );
      }
      throw error;
    }
  }

  // Apply offline metadata only to legacy or bundled entries.
  function applySubscriptionModelMetadata(item) {
    if (item?.metadataSource === 'remote' || item?.metadataSource === 'manual') return false;
    const metadata = getSubscriptionModelMetadata(item?.model);
    if (!metadata) return false;
    let changed = false;
    const fields = [
      'maxOutputTokens',
      'inputPrice',
      'outputPrice',
      'cacheReadPrice',
      'longContextInputThreshold',
      'longContextInputPrice',
      'longContextCacheReadPrice',
      'longContextOutputPrice',
    ];
    for (const field of fields) {
      if (metadata[field] !== undefined && item[field] !== metadata[field]) {
        item[field] = metadata[field];
        changed = true;
      }
    }
    // OpenAI cached input pricing is represented by cacheReadPrice; there is no
    // separate cache-write charge in the public pricing table.
    if (item.cacheWritePrice !== undefined) {
      item.cacheWritePrice = undefined;
      changed = true;
    }
    // 缓存能力是模型能力，不等于“缓存读取价是否为 truthy”。显式能力优先；旧目录没有
    // capability 字段时，只要声明过 cached-input 价格（包括 0）也视为支持。
    const supportsPromptCaching = metadata.supportsPromptCaching
      ?? metadata.cacheReadPrice !== undefined;
    if (item.supportsPromptCaching !== supportsPromptCaching) {
      item.supportsPromptCaching = supportsPromptCaching;
      changed = true;
    }
    if (metadata.supportsVision !== undefined && item.supportsVision !== metadata.supportsVision) {
      item.supportsVision = metadata.supportsVision;
      changed = true;
    }
    if (metadata.supportsReasoning !== undefined && item.supportsReasoning !== metadata.supportsReasoning) {
      item.supportsReasoning = metadata.supportsReasoning;
      changed = true;
    }
    const nextModelOptions = normalizeModelOptions(metadata.modelOptions);
    if (JSON.stringify(item.modelOptions) !== JSON.stringify(nextModelOptions)) {
      item.modelOptions = nextModelOptions;
      changed = true;
    }
    const nextContextWindow = resolveSubscriptionContextWindow(metadata, item.modelOptionValues);
    if (Number.isFinite(nextContextWindow) && item.contextWindow !== nextContextWindow) {
      item.contextWindow = nextContextWindow;
      changed = true;
    }
    const effortLevels = Array.isArray(metadata.reasoningEffortLevels)
      ? metadata.reasoningEffortLevels
      : null;
    if (effortLevels) {
      const sameLevels = Array.isArray(item.reasoningEffortLevels)
        && item.reasoningEffortLevels.length === effortLevels.length
        && item.reasoningEffortLevels.every((level, index) => level === effortLevels[index]);
      if (!sameLevels) {
        item.reasoningEffortLevels = [...effortLevels];
        changed = true;
      }
    } else if (item.reasoningEffortLevels !== undefined) {
      // 切到没有模型级覆盖的订阅模型时，删除旧模型遗留值；toView 会回退到 channel 能力。
      delete item.reasoningEffortLevels;
      changed = true;
    }
    return changed;
  }

  function migrateSubscriptionItem(item) {
    if (!item || item.authMethod !== 'oauth_chatgpt') return false;
    let changed = false;
    // Only repair the recorded legacy label/id mismatch. Absence from the
    // offline list says nothing about entitlement or user-entered ids.
    const legacy = item.model === 'gpt-5.5' && !['manual', 'remote'].includes(item.metadataSource)
      ? SUBSCRIPTION_CATALOG.filter(m => m.label === item.modelLabel?.trim()) : [];
    if (!item.model || legacy.length === 1) {
      item.model = legacy[0]?.id ?? DEFAULT_SUBSCRIPTION_MODEL;
      changed = true;
    }
    if (['manual', 'remote'].includes(item.metadataSource)) return changed;
    if (item.supportsReasoning !== true) {
      item.supportsReasoning = true;
      changed = true;
    }
    if (applySubscriptionModelMetadata(item)) changed = true;
    // model 确定后，label 必须与目录一致：错位的 label（如 gpt-5.5 配 GPT-6 Astra）由
    // applySubscriptionModelMetadata 之外的这步统一纠正，目录没有的 label 保持用户自定义。
    const metadata = getSubscriptionModelMetadata(item.model);
    if (metadata?.label && item.modelLabel !== metadata.label) {
      item.modelLabel = metadata.label;
      changed = true;
    }
    return changed;
  }

  function migrateChannelItem(item) {
    if (!item || typeof item !== 'object') return false;
    let changed = false;
    if (!item.channelId) {
      item.channelId = inferChannelId(item);
      changed = true;
    }
    if (hasLegacyWireOverride(item)) {
      delete item.wireOverride;
      changed = true;
    }
    if (item.authMethod === 'oauth_chatgpt') {
      if (item.channelId !== 'openai') {
        item.channelId = 'openai';
        changed = true;
      }
    }
    if (item.authMethod === 'oauth_grok') {
      if (item.name !== 'Grok 官方') {
        item.name = 'Grok 官方';
        changed = true;
      }
      if (item.channelId !== 'grok') {
        item.channelId = 'grok';
        changed = true;
      }
    }
    // DeepSeek 官方改走 Anthropic 兼容入口：旧 openai-chat + api.deepseek.com
    // 必须迁到 anthropic-messages + api.deepseek.com/anthropic，否则思考强度契约不生效。
    // 模型侧可能仍持久化旧档位 off/default（UI 会优先读模型字段，导致滑条仍只有“标准思考”）。
    if (item.channelId === 'deepseek') {
      const baseUrl = String(item.baseUrl || '').replace(/\/+$/, '');
      const isLegacyDeepSeekOpenAI =
        !baseUrl
        || baseUrl === 'https://api.deepseek.com'
        || baseUrl === 'https://api.deepseek.com/v1';
      if (isLegacyDeepSeekOpenAI && baseUrl !== DEEPSEEK_ANTHROPIC_BASE_URL) {
        item.baseUrl = DEEPSEEK_ANTHROPIC_BASE_URL;
        changed = true;
      }
      if (item.provider === 'openai') {
        item.provider = 'anthropic';
        changed = true;
      }
      // 渠道能力真源：off/low/high/max（默认 high）。覆盖历史 off/default 与空值。
      const targetLevels = ['off', 'low', 'high', 'max'];
      const currentLevels = Array.isArray(item.reasoningEffortLevels)
        ? item.reasoningEffortLevels
        : null;
      const levelsStale = !currentLevels
        || currentLevels.length !== targetLevels.length
        || currentLevels.some((level, index) => level !== targetLevels[index]);
      if (levelsStale) {
        item.reasoningEffortLevels = [...targetLevels];
        changed = true;
      }
      if (item.reasoningDefaultEffort !== 'high') {
        item.reasoningDefaultEffort = 'high';
        changed = true;
      }
      if (item.supportsReasoning !== true) {
        item.supportsReasoning = true;
        changed = true;
      }
      if (item.reasoningParamStyle !== 'anthropic-enabled-output-effort') {
        item.reasoningParamStyle = 'anthropic-enabled-output-effort';
        changed = true;
      }
    }
    // Kimi Coding Plan / Moonshot：旧配置可能仍是 off/default + paramStyle none，
    // UI 优先读模型持久化字段会导致滑条只有“标准思考”。强制对齐官方 K3 多档。
    if (item.channelId === 'kimi-coding-plan' || item.channelId === 'moonshot') {
      const targetLevels = ['off', 'low', 'default', 'max'];
      const currentLevels = Array.isArray(item.reasoningEffortLevels)
        ? item.reasoningEffortLevels
        : null;
      const levelsStale = !currentLevels
        || currentLevels.length !== targetLevels.length
        || currentLevels.some((level, index) => level !== targetLevels[index]);
      if (levelsStale) {
        item.reasoningEffortLevels = [...targetLevels];
        changed = true;
      }
      if (item.reasoningDefaultEffort !== 'default') {
        item.reasoningDefaultEffort = 'default';
        changed = true;
      }
      if (item.supportsReasoning !== true) {
        item.supportsReasoning = true;
        changed = true;
      }
      if (item.reasoningParamStyle !== 'openai-effort') {
        item.reasoningParamStyle = 'openai-effort';
        changed = true;
      }
    }
    // Grok 官方：旧配置可能仍是 4.5 时代的 low/medium/high。
    // UI 优先读模型持久化字段，会把渠道新声明的 xhigh 挡住。
    if (item.channelId === 'grok') {
      const targetLevels = ['low', 'medium', 'high', 'xhigh'];
      const currentLevels = Array.isArray(item.reasoningEffortLevels)
        ? item.reasoningEffortLevels
        : null;
      const levelsStale = !currentLevels
        || currentLevels.length !== targetLevels.length
        || currentLevels.some((level, index) => level !== targetLevels[index]);
      if (levelsStale) {
        item.reasoningEffortLevels = [...targetLevels];
        changed = true;
      }
      if (item.reasoningDefaultEffort !== 'high') {
        item.reasoningDefaultEffort = 'high';
        changed = true;
      }
      if (item.supportsReasoning !== true) {
        item.supportsReasoning = true;
        changed = true;
      }
      if (item.reasoningParamStyle !== 'openai-effort') {
        item.reasoningParamStyle = 'openai-effort';
        changed = true;
      }
    }
    if (item.customHeaders && typeof item.customHeaders === 'object') {
      try {
        validateCustomHeaders(item.customHeaders);
      } catch {
        if (item.customHeadersInvalid !== true) {
          item.customHeadersInvalid = true;
          changed = true;
        }
      }
    }
    return changed;
  }

  // B-2 多模型分组迁移:旧数据每条记录都是独立的 provider+单模型,
  // 缺 groupId。这里让每条旧记录自成一组(groupId = 自身 id),
  // 语义与迁移前完全一致(一个 provider 一个模型),不动加密密钥、零风险。
  function migrateGroupId(item) {
    if (!item || typeof item !== 'object') return false;
    if ((typeof item.groupId === 'string' && item.groupId) || !item.id) return false;
    item.groupId = item.id;
    return true;
  }

  function mergeLegacySecret(group, field, value) {
    if (group[`${field}Present`]) {
      const current = field === 'oauthTokens'
        ? JSON.stringify(group[field] || null)
        : String(group[field] || '');
      const incoming = field === 'oauthTokens'
        ? JSON.stringify(value || null)
        : String(value || '');
      if (!secretsEqual(current, incoming)) {
        throw new Error(`legacy_credential_conflict:${group.groupId}:${field}`);
      }
      return;
    }
    group[`${field}Present`] = true;
    group[field] = value;
  }

  function rollbackCredentialSnapshots(snapshots, cause) {
    const rollbackErrors = [];
    for (const [groupId, snapshot] of snapshots) {
      try {
        restoreGroupSecrets(groupId, snapshot);
      } catch (error) {
        rollbackErrors.push(error);
      }
    }
    if (rollbackErrors.length > 0) {
      throw new AggregateError(
        [cause, ...rollbackErrors],
        'credential_migration_rollback_failed',
      );
    }
    throw cause;
  }

  function migrateLegacyCredentials(items) {
    const groups = new Map();
    for (const item of items) {
      const hasLegacySecret = item.apiKey !== undefined
        || item.oauthTokens !== undefined;
      if (!hasLegacySecret) continue;
      const groupId = groupKey(item);
      if (!groupId) throw new Error('legacy_credential_group_missing');
      const group = groups.get(groupId) || { groupId };
      if (item.apiKey !== undefined) {
        mergeLegacySecret(group, 'apiKey', legacySecretDecryptor(item.apiKey));
      }
      if (item.oauthTokens !== undefined) {
        mergeLegacySecret(
          group,
          'oauthTokens',
          parseLegacyTokens(item.oauthTokens, legacySecretDecryptor),
        );
      }
      groups.set(groupId, group);
    }
    if (groups.size === 0) return null;

    const snapshots = new Map();
    for (const group of groups.values()) {
      snapshots.set(group.groupId, snapshotGroupSecrets(group.groupId));
    }
    try {
      for (const group of groups.values()) {
        if (group.apiKeyPresent) setGroupApiKey(group.groupId, group.apiKey);
        if (group.oauthTokensPresent) setGroupOAuthTokens(group.groupId, group.oauthTokens);
      }
    } catch (error) {
      rollbackCredentialSnapshots(snapshots, error);
    }

    for (const item of items) {
      const group = groups.get(groupKey(item));
      if (!group) continue;
      if (group.apiKeyPresent) {
        item.apiKeyConfigured = Boolean(group.apiKey);
        if (group.apiKey) item.apiKeyMasked = maskApiKey(group.apiKey);
        else delete item.apiKeyMasked;
      }
      if (group.oauthTokensPresent) {
        const tokens = group.oauthTokens;
        item.oauthConfigured = Boolean(tokens?.access);
        if (typeof tokens?.expires === 'number') item.oauthExpires = tokens.expires;
        else delete item.oauthExpires;
        if (tokens?.accountId) item.oauthAccountId = String(tokens.accountId);
        else delete item.oauthAccountId;
      }
      delete item.apiKey;
      delete item.oauthTokens;
    }
    return snapshots;
  }

  function channelFromItem(item, existing) {
    const { spendBudget: _budget, ...fields } = item;
    const channel = { ...existing, ...fields, id: groupKey(item) };
    // Check the merged channel so an obsolete inherited wire cannot come back.
    if (hasLegacyWireOverride(channel) || channel.wireOverride === undefined) delete channel.wireOverride;
    for (const field of [
      'model', 'modelLabel', 'metadataSource', 'pricingSource', 'metadataSyncedAt',
      'contextWindow', 'maxOutputTokens', 'modelOptions', 'modelOptionValues',
      'inputPrice', 'outputPrice', 'cacheWritePrice', 'cacheReadPrice', 'currency',
      'longContextInputThreshold', 'longContextInputPrice', 'longContextCacheReadPrice',
      'longContextOutputPrice', 'supportsVision', 'supportsReasoning',
      'supportsPromptCaching', 'reasoningParamStyle', 'reasoningEffortMap',
      'reasoningEffortLevels', 'reasoningEffortValues', 'enabled', 'isDefault',
    ]) delete channel[field];
    for (const field of ['apiKey', 'oauthTokens', ...LEGACY_OAUTH_CLIENT_FIELDS]) delete channel[field];
    channel.groupId = channel.id;
    return channel;
  }

  function readStoredState() {
    let snapshot;
    for (let attempt = 0; ; attempt++) {
      try {
        snapshot = readModelConfigFile(configFile);
        break;
      } catch (error) {
        if (error.message !== 'model_config_changed' || attempt === 4) throw error;
      }
    }
    const parsed = snapshot.value;
    const flat = Array.isArray(parsed) ? parsed : parsed.providers;
    if (Array.isArray(flat)) {
      const channels = new Map();
      for (const item of flat) {
        const groupId = groupKey(item);
        if (!channels.has(groupId) || !retiredModelConfigCode(item)) {
          channels.set(groupId, channelFromItem(item));
        }
      }
      return { channels: [...channels.values()], models: flat, legacy: true, snapshot };
    }
    if (parsed && Array.isArray(parsed.channels) && Array.isArray(parsed.models)) {
      return { channels: parsed.channels, models: parsed.models, legacy: false, snapshot };
    }
    throw new Error('model_config_invalid');
  }

  function retiredRowCode(model, channels) {
    return retiredModelConfigCode(model) || retiredModelConfigCode(channels.get(groupKey(model)));
  }

  function retiredBindingCode(id) {
    const { channels, models } = readStoredState();
    const channelMap = new Map(channels.map(channel => [channel.id || channel.groupId, channel]));
    const model = models.find(row => row.id === id);
    return model ? retiredRowCode(model, channelMap) : retiredModelConfigCode(channelMap.get(id));
  }

  function rejectRetired(code) {
    if (code) throw Object.assign(new Error(code), { code });
  }

  function readAll() {
    return readConfigView().items;
  }

  function readConfigView() {
    const view = readNormalizedSnapshot();
    if (!view.migrated) return view;
    try {
      const current = withModelConfigLock(configFile, readAndMigrateLocked, { timeoutMs: 0 });
      warnedMigrationBusy = false;
      return current;
    } catch (error) {
      if (error.message !== 'model_config_lock_busy') throw error;
      if (!warnedMigrationBusy) {
        warnedMigrationBusy = true;
        console.warn('Model configuration migration deferred while its write lock is busy. Showing the current configuration.');
      }
      return view;
    }
  }

  function readNormalizedSnapshot() {
    const state = readStoredState();
    let legacyChannelsCleaned = false;
    state.channels = state.channels.map(channel => {
      if (retiredModelConfigCode(channel)) return channel;
      const fields = LEGACY_OAUTH_CLIENT_FIELDS.filter(field => Object.hasOwn(channel, field));
      if (hasLegacyWireOverride(channel)) fields.push('wireOverride');
      if (fields.length === 0) return channel;
      const clean = { ...channel };
      for (const field of fields) delete clean[field];
      legacyChannelsCleaned = true;
      return clean;
    });
    const channels = new Map(state.channels.map((channel) => [channel.id || channel.groupId, channel]));
    let legacyChannelValuesCleaned = false;
    const parsed = state.models.filter(model => !retiredRowCode(model, channels)).map((model) => {
      const channel = channels.get(groupKey(model));
      if (!channel) return { ...model };
      // 模型条目值优先于渠道级残留值（thinking 档位等模型级字段是按模型声明的；
      // 渠道层若曾因 writeAll 白名单缺口沾上模型值，以模型值为准并忽略渠道残留）。
      const merged = { ...channel, ...model, groupId: channel.id || channel.groupId, spendBudget: channel.spendBudget };
      // 清洗历史脏数据：渠道层残留的 reasoningEffortValues 不参与合并后的模型值，
      // 仅当模型自身无声明时交由 backfill/静态表链路重新判定；模型有值时渠道残留
      // 已被合并值覆盖，同样视为需要清洗（写盘时 channelFromItem 白名单会拦截，
      // 这里通过触发 migrated 让 writeAll 重建无残留的 channel）。
      if (merged.reasoningEffortValues !== undefined
        && channel.reasoningEffortValues !== undefined) {
        legacyChannelValuesCleaned = true;
      }
      if (merged.reasoningEffortValues !== undefined
        && model.reasoningEffortValues === undefined) {
        delete merged.reasoningEffortValues;
        legacyChannelValuesCleaned = true;
      }
      return merged;
    });
    let migrated = (state.legacy && parsed.length > 0) || legacyChannelsCleaned || legacyChannelValuesCleaned;
    for (const item of parsed) {
      if (migrateChannelItem(item)) migrated = true;
      if (migrateSubscriptionItem(item)) migrated = true;
      if (migrateGroupId(item)) migrated = true;
      if (item.apiKey !== undefined || item.oauthTokens !== undefined) migrated = true;
      for (const field of LEGACY_OAUTH_CLIENT_FIELDS) {
        if (Object.hasOwn(item, field)) {
          delete item[field];
          migrated = true;
        }
      }
    }
    return { state, items: parsed, migrated };
  }

  function readAndMigrateLocked() {
    const view = readNormalizedSnapshot();
    if (!view.migrated) return view;
    const credentialSnapshots = migrateLegacyCredentials(view.items);
    try {
      writeAll(view.items, undefined, view.state);
    } catch (error) {
      if (credentialSnapshots) rollbackCredentialSnapshots(credentialSnapshots, error);
      throw error;
    }
    return view;
  }

  function writeAll(items, channelsOverride, previous = readStoredState()) {
    const channels = new Map(
      (channelsOverride || previous.channels).map((channel) => [channel.id || channel.groupId, channel]),
    );
    for (const item of items) {
      const groupId = groupKey(item);
      channels.set(groupId, channelFromItem(item, channels.get(groupId)));
    }
    const models = items.map((item) => {
      const model = { ...item };
      const channel = channels.get(groupKey(item));
      for (const field of Object.keys(channel || {})) {
        if (field === 'wireOverride' && model.wireOverride !== channel.wireOverride) continue;
        if (field !== 'id' && field !== 'groupId') delete model[field];
      }
      delete model.spendBudget;
      model.id = item.id;
      model.groupId = groupKey(item);
      return model;
    });
    const previousChannels = new Map(previous.channels.map(channel => [channel.id || channel.groupId, channel]));
    // Preserve original retired rows on writes to another model. They never enter migration or credential access.
    models.push(...previous.models.filter(model => retiredRowCode(model, previousChannels)));
    const root = Array.isArray(previous.snapshot.value) ? {} : previous.snapshot.value;
    const stored = { ...root, version: 2, channels: [...channels.values()], models };
    if (previous.legacy) delete stored.providers;
    replaceModelConfigFile(configFile, previous.snapshot.revision, stored);
  }

  function toView(item) {
    const oauthStatus = oauthStatusOf(item);
    const resolved = (() => {
      try {
        // 模型目录/元数据源(如 models.dev/remote)常把 supportsPromptCaching 落成 null。
        // 若直接透传给 resolveChannel，其 `!== undefined` 分支会把 null 当「禁用缓存」
        // (Boolean(null)=false)，覆盖渠道 descriptor 的 promptCache: true。
        // 这里把 null/undefined 视为「未声明」，仅在显式 true/false 时透传，
        // 让渠道能力(如 DeepSeek promptCache: true)正确倒档。
        const resolveInput = { ...item };
        if (resolveInput.supportsPromptCaching == null) delete resolveInput.supportsPromptCaching;
        return resolveChannel({
          ...resolveInput,
          apiKey: item.apiKeyConfigured || item.oauthConfigured ? 'configured' : '',
          accountId: oauthStatus?.accountId,
        });
      } catch {
        return null;
      }
    })();
    const syncedEffortLevels = modelReasoningLevels({
      reasoningEffortLevels: Array.isArray(item.reasoningEffortValues)
        ? item.reasoningEffortValues.map((value) => {
          if (typeof value !== 'string') return undefined;
          const effort = value.trim().toLowerCase();
          return effort === 'none' || effort === 'minimal' ? 'off' : effort;
        })
        : undefined,
    });
    return {
      id: item.id,
      groupId: item.groupId || item.id,
      provider: item.provider,
      channelId: item.channelId || inferChannelId(item),
      resolvedWire: resolved?.wire,
      wireOverride: item.wireOverride,
      authMethod: item.authMethod || 'api_key',
      oauthStatus,
      accountUsageRevision: accountUsageRevisions.revision(item),
      name: item.name,
      baseUrl: item.baseUrl,
      model: item.model,
      modelLabel: item.modelLabel || undefined,
      metadataSource: item.metadataSource || undefined,
      pricingSource: item.pricingSource || undefined,
      currency: item.currency ?? undefined,
      spendBudget: item.spendBudget || undefined,
      metadataSyncedAt: item.metadataSyncedAt || undefined,
      enabled: item.enabled,
      isDefault: item.isDefault,
      createdAt: item.createdAt,
      contextWindow: item.contextWindow || undefined,
      maxOutputTokens: item.maxOutputTokens || undefined,
      modelOptions: normalizeModelOptions(item.modelOptions),
      modelOptionValues: normalizeModelOptionValues(item.modelOptionValues),
      inputPrice: item.inputPrice ?? undefined,
      outputPrice: item.outputPrice ?? undefined,
      cacheWritePrice: item.cacheWritePrice ?? undefined,
      cacheReadPrice: item.cacheReadPrice ?? undefined,
      longContextInputThreshold: item.longContextInputThreshold ?? undefined,
      longContextInputPrice: item.longContextInputPrice ?? undefined,
      longContextCacheReadPrice: item.longContextCacheReadPrice ?? undefined,
      longContextOutputPrice: item.longContextOutputPrice ?? undefined,
      supportsVision: item.supportsVision ?? undefined,
      supportsReasoning: item.supportsReasoning ?? undefined,
      // 缓存能力回填：模型条目未显式声明时，仅在渠道能力为 true 时回填为 true。
      // 模型目录(如 models.dev/remote)通常不带 supportsPromptCaching 字段，
      // 若直接透传 null/undefined，渲染层门控(supportsPromptCaching === true)会失守。
      // 渠道声明(如 DeepSeek promptCache: true)在此作为权威回退；
      // 但渠道明确不支持缓存或不可解析时保持 undefined，
      // 避免把「无缓存语义」误判成「禁用缓存」。
      supportsPromptCaching: item.supportsPromptCaching ?? (resolved?.supportsPromptCaching === true ? true : undefined),
      // 同步落库的模型级思考档位声明（wire 原值），供渲染层与运行时共同消费。
      reasoningEffortValues: Array.isArray(item.reasoningEffortValues) && item.reasoningEffortValues.length
        ? item.reasoningEffortValues
        : undefined,
      // DeepSeek / Kimi / Grok / OpenCode Go：渠道级思考契约优先于模型历史缓存。
      // 避免旧五档盖住模型自己的声明。其他渠道仍是模型字段优先。
      reasoningParamStyle: (
        item.channelId === 'deepseek'
        || item.channelId === 'kimi-coding-plan'
        || item.channelId === 'moonshot'
        || item.channelId === 'grok'
        || item.channelId === 'opencode-go'
      )
        ? (resolved?.reasoningParamStyle ?? item.reasoningParamStyle ?? undefined)
        : (item.reasoningParamStyle ?? undefined),
      reasoningEffortMap: (
        item.channelId === 'deepseek'
        || item.channelId === 'kimi-coding-plan'
        || item.channelId === 'moonshot'
        || item.channelId === 'grok'
        || item.channelId === 'opencode-go'
      )
        ? (resolved?.reasoningEffortMap ?? item.reasoningEffortMap ?? undefined)
        : (item.reasoningEffortMap ?? undefined),
      // 思考档位声明（模型级）：同步落库值优先，其次渠道运行时解析值，最后历史缓存。
      // opencode-go 等按模型声明的渠道，同步声明（如 models.dev effort values）覆盖
      // 静态兜底表；未声明时保持渠道级兜底（空声明不发明档位）。
      reasoningEffortLevels: (
        syncedEffortLevels.length
          ? syncedEffortLevels
          : (
              item.channelId === 'deepseek'
              || item.channelId === 'kimi-coding-plan'
              || item.channelId === 'moonshot'
              || item.channelId === 'grok'
              || item.channelId === 'opencode-go'
                ? (resolved?.reasoningEffortLevels ?? item.reasoningEffortLevels)
                : (item.reasoningEffortLevels ?? resolved?.reasoningEffortLevels)
            )
      ) ?? undefined,
      reasoningDefaultEffort: (
        item.channelId === 'deepseek'
        || item.channelId === 'kimi-coding-plan'
        || item.channelId === 'moonshot'
        || item.channelId === 'grok'
        || item.channelId === 'opencode-go'
          ? (resolved?.reasoningDefaultEffort ?? item.reasoningDefaultEffort)
          : (item.reasoningDefaultEffort ?? resolved?.reasoningDefaultEffort)
      ) ?? undefined,
      customHeaders: item.customHeaders ?? undefined,
      customHeadersInvalid: item.customHeadersInvalid ?? undefined,
      serviceTemplateId:
        item.serviceTemplateId
        || resolveServiceTemplateId({
          channelId: item.channelId || inferChannelId(item),
          authMethod: item.authMethod || 'api_key',
        })
        || undefined,
      connectionState: item.connectionState || undefined,
      connectionStateReason: item.connectionStateReason || undefined,
      configVersion: item.configVersion || undefined,
      lastCheckedAt: item.lastCheckedAt || undefined,
      lastSuccessAt: item.lastSuccessAt || undefined,
      lastErrorCategory: item.lastErrorCategory || undefined,
      lastDiagnostic: item.lastDiagnostic || undefined,
      apiKeyMasked: item.apiKeyMasked || '',
      // 订阅链路无 API Key,凭据是否就绪以 OAuth 登录态(connected)为准；
      apiKeyConfigured:
        isOAuthAuthMethod(item.authMethod)
          ? oauthStatus?.status === 'connected'
          : Boolean(item.apiKeyConfigured),
    };
  }

  function listProviders() {
    return readAll().map(toView);
  }

  function listGroups() {
    const { state, items: models } = readConfigView();
    const modelsByGroup = new Map();
    for (const model of models) {
      const groupId = groupKey(model);
      const groupModels = modelsByGroup.get(groupId) || [];
      groupModels.push(model);
      modelsByGroup.set(groupId, groupModels);
    }
    return state.channels.flatMap((channel) => {
      if (retiredModelConfigCode(channel)) return [];
      const groupId = channel.id || channel.groupId;
      const groupModels = modelsByGroup.get(groupId) || [];
      if (groupModels.length > 0) return groupModels.map(toView);
      const representative = {
        ...channel,
        id: groupId,
        groupId,
        model: '',
        enabled: false,
        isDefault: false,
        createdAt: channel.createdAt || new Date().toISOString(),
      };
      return [{ ...toView(representative), id: groupId, groupId, model: '' }];
    });
  }

  // 兼容旧 IPC 名称，但返回的仍是已配置模型真值。模型目录只在设置页作为候选来源，
  // 不再在聊天/路由层虚拟展开，否则持久化多模型会与目录形成 N×M 笛卡尔积。
  function listChatProviders() {
    return listProviders();
  }

  function addProvider(input) {
    rejectRetired(retiredModelConfigCode(input) || (input.groupId && retiredBindingCode(input.groupId)));
    const { provider, groupId: rawGroupId, channelId: rawChannelId, wireOverride, authMethod, name, baseUrl, model, modelLabel, metadataSource, pricingSource, metadataSyncedAt, apiKey, contextWindow, maxOutputTokens, modelOptions, modelOptionValues, inputPrice, outputPrice, cacheWritePrice, cacheReadPrice, supportsVision, supportsReasoning, supportsPromptCaching, reasoningParamStyle, reasoningEffortMap, reasoningEffortValues, customHeaders, serviceTemplateId } = input;
    const items = readAll();
    const method = normalizeAuthMethod(authMethod);
    const channelId = method === 'oauth_chatgpt' ? 'openai'
      : method === 'oauth_grok' ? 'grok'
        : (rawChannelId || inferChannelId({ provider, authMethod: method }));
    const defaults = rawChannelId ? defaultsForChannel(channelId) : (PROVIDER_DEFAULTS[provider] || defaultsForChannel(channelId));
    if (customHeaders) validateCustomHeaders(customHeaders);
    // 订阅(OAuth)身份写死:名称/baseURL 固定,不接受外部传入。model 留待登录后选择。
    const isSubscription = method === 'oauth_chatgpt';
    const isGrokOAuth = method === 'oauth_grok';
    const selectedModel = model || (isSubscription ? DEFAULT_SUBSCRIPTION_MODEL : defaults.model);
    if (isSubscription && !validSubscriptionId(selectedModel)) {
      throw new Error('model_selection_invalid');
    }
    const discovered = isSubscription && ['manual', 'remote'].includes(metadataSource);
    const subscriptionMetadata = discovered
      ? { contextWindow, supportsReasoning, supportsVision, reasoningEffortLevels: reasoningEffortValues }
      : isSubscription ? getSubscriptionModelMetadata(selectedModel) : null;
    const resolved = resolveChannel({
      channelId,
      wireOverride,
      authMethod: method,
      baseUrl: isSubscription ? CHATGPT_SUBSCRIPTION_BASE_URL : (baseUrl || defaults.baseUrl),
      apiKey: isSubscription || isGrokOAuth ? '' : (apiKey || ''),
      supportsReasoning: isSubscription ? true : supportsReasoning,
      supportsPromptCaching: isSubscription
        ? (subscriptionMetadata?.supportsPromptCaching ?? subscriptionMetadata?.cacheReadPrice !== undefined)
        : supportsPromptCaching,
      supportsVision,
      reasoningParamStyle,
      reasoningEffortMap,
      // 思考档位声明：数组（含空）原样落库；undefined 交由运行时静态表/回填链路。
      reasoningEffortValues: Array.isArray(reasoningEffortValues) ? [...reasoningEffortValues] : undefined,
      customHeaders,
    });
    const newId = randomUUID();
    const item = {
      id: newId,
      // 传了 groupId 则归入已有组(同组共享凭证,是该 provider 的又一个模型);
      // 不传则自成一组。
      groupId: (typeof rawGroupId === 'string' && rawGroupId) ? rawGroupId : newId,
      provider: provider || resolved.legacyProvider,
      channelId,
      wireOverride: isSubscription || isGrokOAuth ? undefined : wireOverride,
      authMethod: method,
      serviceTemplateId: serviceTemplateId
        || resolveServiceTemplateId({ channelId, authMethod: method })
        || undefined,
      configVersion: 1,
      connectionState: 'pending_verification',
      name: isSubscription ? CHATGPT_SUBSCRIPTION_NAME : isGrokOAuth ? (name || 'Grok 官方') : name || provider || 'Untitled',
      baseUrl: isSubscription ? CHATGPT_SUBSCRIPTION_BASE_URL : baseUrl || defaults.baseUrl,
      model: selectedModel,
      modelLabel: modelLabel || undefined,
      metadataSource: isSubscription && !discovered ? 'builtin' : metadataSource,
      pricingSource: isSubscription ? undefined : pricingSource,
      currency: !isSubscription && ['USD', 'CNY'].includes(input.currency) ? input.currency : undefined,
      metadataSyncedAt: isSubscription ? new Date().toISOString() : metadataSyncedAt,
      apiKeyConfigured: false,
      oauthConfigured: false,
      enabled: true,
      isDefault: items.length === 0,
      createdAt: new Date().toISOString(),
      contextWindow: isSubscription
        ? resolveSubscriptionContextWindow(subscriptionMetadata, normalizeModelOptionValues(modelOptionValues))
        : (contextWindow || undefined),
      maxOutputTokens: isSubscription ? subscriptionMetadata?.maxOutputTokens : (maxOutputTokens || undefined),
      modelOptions: normalizeModelOptions(isSubscription ? subscriptionMetadata?.modelOptions : modelOptions),
      modelOptionValues: normalizeModelOptionValues(modelOptionValues),
      inputPrice: isSubscription ? subscriptionMetadata?.inputPrice : (inputPrice ?? undefined),
      outputPrice: isSubscription ? subscriptionMetadata?.outputPrice : (outputPrice ?? undefined),
      cacheWritePrice: isSubscription ? undefined : (cacheWritePrice ?? undefined),
      cacheReadPrice: isSubscription ? subscriptionMetadata?.cacheReadPrice : (cacheReadPrice ?? undefined),
      longContextInputThreshold: isSubscription ? subscriptionMetadata?.longContextInputThreshold : input.longContextInputThreshold,
      longContextInputPrice: isSubscription ? subscriptionMetadata?.longContextInputPrice : input.longContextInputPrice,
      longContextCacheReadPrice: isSubscription ? subscriptionMetadata?.longContextCacheReadPrice : input.longContextCacheReadPrice,
      longContextOutputPrice: isSubscription ? subscriptionMetadata?.longContextOutputPrice : input.longContextOutputPrice,
      supportsVision: isSubscription
        ? subscriptionMetadata?.supportsVision
        : (supportsVision ?? undefined),
      // 订阅链路(codex/responses)原生支持思考强度,默认开启。
      supportsReasoning: isSubscription
        ? (subscriptionMetadata?.supportsReasoning ?? true)
        : (supportsReasoning ?? undefined),
      supportsPromptCaching: isSubscription
        ? (subscriptionMetadata?.supportsPromptCaching ?? subscriptionMetadata?.cacheReadPrice !== undefined)
        : supportsPromptCaching,
      reasoningParamStyle: reasoningParamStyle || undefined,
      reasoningEffortMap: resolved.reasoningEffortMap || undefined,
      // 拉取/导入链路带来的模型级思考档位声明（同步声明优先于渠道静态表）。
      reasoningEffortValues: Array.isArray(reasoningEffortValues) ? [...reasoningEffortValues] : undefined,
      reasoningEffortLevels: subscriptionMetadata?.reasoningEffortLevels
        ? [...subscriptionMetadata.reasoningEffortLevels]
        : resolved.reasoningEffortLevels || undefined,
      reasoningDefaultEffort: input.reasoningDefaultEffort ?? subscriptionMetadata?.reasoningDefaultEffort ?? resolved.reasoningDefaultEffort,
      customHeaders: customHeaders || undefined,
    };
    item.provider = legacyProviderForWire(resolved.wire);

    const existingGroup = items.find((candidate) => groupKey(candidate) === item.groupId);
    if (existingGroup) {
      item.apiKeyConfigured = Boolean(existingGroup.apiKeyConfigured);
      item.apiKeyMasked = existingGroup.apiKeyMasked || undefined;
      item.oauthConfigured = Boolean(existingGroup.oauthConfigured);
      item.oauthExpires = existingGroup.oauthExpires;
      item.oauthAccountId = existingGroup.oauthAccountId;
      items.push(item);
      writeAll(items);
      return toView(item);
    }

    const storedApiKey = isOAuthAuthMethod(method) ? '' : String(apiKey || '');
    item.apiKeyConfigured = Boolean(storedApiKey);
    item.apiKeyMasked = storedApiKey ? maskApiKey(storedApiKey) : undefined;
    items.push(item);
    return withGroupSecretTransaction(
      item.groupId,
      () => {
        setGroupApiKey(item.groupId, storedApiKey);
      },
      () => {
        writeAll(items);
        return toView(item);
      },
    );
  }

  function updateProvider(id, patch) {
    rejectRetired(retiredModelConfigCode(patch) || retiredBindingCode(id));
    const items = readAll();
    const idx = items.findIndex((i) => i.id === id);
    if (idx < 0) throw new Error(`Provider ${id} not found`);
    const item = items[idx];
    const groupId = groupKey(item);
    const previousAuthMethod = normalizeAuthMethod(item.authMethod);
    if (patch.authMethod !== undefined) item.authMethod = normalizeAuthMethod(patch.authMethod);
    const leavingOAuth = isOAuthAuthMethod(previousAuthMethod) && !isOAuthAuthMethod(item.authMethod);
    if (patch.provider !== undefined) {
      item.provider = patch.provider;
      if (patch.channelId === undefined) {
        item.channelId = inferChannelId({ provider: patch.provider, authMethod: item.authMethod });
      }
    }
    if (patch.channelId !== undefined) item.channelId = patch.channelId;
    if (patch.wireOverride !== undefined) item.wireOverride = patch.wireOverride || undefined;
    if (patch.name !== undefined) item.name = patch.name;
    if (patch.baseUrl !== undefined) item.baseUrl = patch.baseUrl;
    if (patch.model !== undefined) {
      const nextModel = String(patch.model || '').trim();
      if (!nextModel) throw new Error('model is required');
      if (item.authMethod === 'oauth_chatgpt' && !validSubscriptionId(nextModel)) throw new Error('model_selection_invalid');
      // 同渠道内 model id 必须唯一；允许保留自身当前值。
      if (items.some((other) => other.id !== id
        && (other.groupId || other.id) === groupId
        && String(other.model || '').trim() === nextModel)) {
        throw new Error(`Model ${nextModel} already exists in provider group`);
      }
      item.model = nextModel;
      // 改 model 后默认清掉旧昵称；若本次 patch 同时带 modelLabel，随后会写回。
      delete item.modelLabel;
    }
    applyExplicitModelMetadataPatch(item, patch);
    if (patch.modelOptions !== undefined) item.modelOptions = normalizeModelOptions(patch.modelOptions);
    if (patch.modelOptionValues !== undefined) item.modelOptionValues = normalizeModelOptionValues(patch.modelOptionValues);
    if (patch.enabled !== undefined) item.enabled = patch.enabled;
    if (patch.apiKey !== undefined) {
      syncGroupSecretMetadata(items, groupId, {
        apiKeyConfigured: Boolean(patch.apiKey),
        apiKeyMasked: patch.apiKey ? maskApiKey(patch.apiKey) : undefined,
      });
    }
    if (patch.customHeaders !== undefined) {
      validateCustomHeaders(patch.customHeaders || {});
      item.customHeaders = patch.customHeaders || undefined;
      delete item.customHeadersInvalid;
    }
    if (leavingOAuth) {
      invalidateCatalog(groupId);
      syncGroupSecretMetadata(items, groupId, {
        oauthConfigured: false,
        oauthExpires: undefined,
        oauthAccountId: undefined,
      });
    }
    if (item.authMethod === 'oauth_chatgpt') {
      item.name = CHATGPT_SUBSCRIPTION_NAME;
      item.baseUrl = CHATGPT_SUBSCRIPTION_BASE_URL;
      item.channelId = 'openai';
      delete item.wireOverride;
      item.provider = 'openai';
      if (item.metadataSource === 'remote') {
        delete item.modelOptions;
        delete item.modelOptionValues;
        if (Array.isArray(patch.reasoningEffortValues)) item.reasoningEffortLevels = [...patch.reasoningEffortValues];
      } else {
        item.supportsReasoning = true;
      }
      applySubscriptionModelMetadata(item);
    }
    if (item.authMethod === 'oauth_grok') {
      item.name = 'Grok 官方';
      item.channelId = 'grok';
      delete item.wireOverride;
      item.provider = 'openai';
      item.baseUrl = defaultsForChannel('grok').baseUrl;
      item.supportsReasoning = true;
    }
    const resolved = resolveChannel({
      ...item,
      apiKey: item.apiKeyConfigured || item.oauthConfigured ? 'configured' : '',
      accountId: oauthStatusOf(item)?.accountId,
    });
    item.provider = legacyProviderForWire(resolved.wire);
    items[idx] = item;
    return withGroupSecretTransaction(
      groupId,
      () => {
        if (patch.apiKey !== undefined) setGroupApiKey(groupId, patch.apiKey || '');
        if (leavingOAuth) {
          setGroupOAuthTokens(groupId, null);
        }
      },
      () => {
        writeAll(items);
        return toView(item);
      },
    );
  }

  function removeProvider(id) {
    let items = readAll();
    const removed = items.find((i) => i.id === id);
    items = items.filter((i) => i.id !== id);
    if (removed?.isDefault && items.length > 0) {
      items[0].isDefault = true;
    }
    // A model and its channel have separate lifecycles. In particular, removing the
    // final model keeps the channel and its credentials so models can be re-added.
    writeAll(items);
    return items.map(toView);
  }

  // B-2 删除整个 provider 组(同 groupId 的全部模型)。
  // 若删掉的组里含当前默认模型,则把剩余首条记录设为默认(与 removeProvider 一致)。
  function removeGroup(groupId) {
    rejectRetired(retiredBindingCode(groupId));
    let items = readAll();
    const removed = items.filter((i) => groupKey(i) === groupId);
    const hadDefault = removed.some((i) => i.isDefault);
    items = items.filter((i) => groupKey(i) !== groupId);
    if (hadDefault && items.length > 0) {
      items[0].isDefault = true;
    }
    const state = readStoredState();
    const channelExists = state.channels.some((channel) => (channel.id || channel.groupId) === groupId);
    if (!channelExists) {
      writeAll(items);
      return items.map(toView);
    }
    const remainingChannels = state.channels.filter(
      (channel) => (channel.id || channel.groupId) !== groupId,
    );
    return withGroupSecretTransaction(
      groupId,
      () => removeGroupSecrets(groupId),
      () => {
        writeAll(items, remainingChannels);
        invalidateCatalog(groupId);
        return items.map(toView);
      },
    );
  }

  function setDefault(id) {
    const items = readAll();
    // 防御:OAuth(订阅)类型且会话非 connected(过期/未登录)时,禁止设为默认。
    // 激活了也无法发起对话,只会在真正请求时才报错;前端已禁用按钮,此处兜住其它入口。
    const target = items.find((i) => i.id === id);
    if (target && isOAuthAuthMethod(target.authMethod)) {
      const status = oauthStatusOf(target)?.status;
      if (status !== 'connected') {
        throw new Error('OAUTH_SESSION_NOT_CONNECTED');
      }
    }
    for (const item of items) {
      item.isDefault = item.id === id;
    }
    writeAll(items);
    return items.map(toView);
  }

  // 复制一个已有 provider，生成可独立编辑的副本。
  // 订阅(OAuth)类型不允许复制：其身份绑定登录态/token，复制无意义且有安全风险。
  // 副本：新 id/新 groupId、不继承默认标记、不复制 OAuth token，名称智能去重。
  // API Key 与 OAuth client secret 按产品决策复制到副本自己的 Vault 键，副本开箱即用。
  function duplicateProvider(id) {
    const items = readAll();
    const source = items.find((i) => i.id === id);
    if (!source) throw new Error(`Provider ${id} not found`);
    if (isOAuthAuthMethod(source.authMethod)) {
      throw new Error('Subscription providers cannot be duplicated');
    }
    const copyId = randomUUID();
    const copy = {
      ...source,
      id: copyId,
      groupId: copyId,
      spendBudget: undefined,
      name: nextCopyName(source.name, items.map((i) => i.name)),
      oauthConfigured: false,
      oauthExpires: undefined,
      oauthAccountId: undefined,
      isDefault: false,
      enabled: true,
      createdAt: new Date().toISOString(),
    };
    const sourceApiKey = readApiKey(source);
    copy.apiKeyConfigured = Boolean(sourceApiKey);
    copy.apiKeyMasked = sourceApiKey ? maskApiKey(sourceApiKey) : undefined;
    items.push(copy);
    return withGroupSecretTransaction(
      copy.groupId,
      () => {
        setGroupApiKey(copy.groupId, sourceApiKey);
        setGroupOAuthTokens(copy.groupId, null);
      },
      () => {
        writeAll(items);
        return toView(copy);
      },
    );
  }

  // B-2 在已有 provider 组内新增一个模型:凭证(apiKey/baseUrl/provider 归属)
  // 继承自组内首条记录,调用方无需重填凭证;模型级参数由 patch 提供。
  // 复用 addProvider 的完整 wire/channel/定价解析,保证路由字段正确。
  // 所有认证类型都允许在同一连接下持久化多个已配置模型；目录本身只提供候选。
  // 同渠道复制一条模型配置：新 id、model 追加 -copy、显示名追加「副本」/(Copy)，
  // 模型侧元数据一并克隆；连接信息与密钥由 group 继承（走 addModel）。
  function duplicateModel(id) {
    const items = readAll();
    const source = items.find((i) => i.id === id);
    if (!source) throw new Error(`Provider ${id} not found`);
    const groupId = source.groupId || source.id;
    const siblings = items.filter((i) => (i.groupId || i.id) === groupId);
    const modelId = nextCopyModelId(
      source.model,
      siblings.map((s) => s.model),
    );
    const copyName = nextCopyName(
      source.name || source.modelLabel || source.model || 'model',
      siblings.map((s) => s.name),
    );
    const sourceLabel = source.modelLabel || source.name || source.model || 'model';
    const copyLabel = nextCopyName(
      sourceLabel,
      siblings.map((s) => s.modelLabel || s.name),
    );
    return addModel(groupId, {
      model: modelId,
      name: copyName,
      modelLabel: copyLabel,
      contextWindow: source.contextWindow,
      maxOutputTokens: source.maxOutputTokens,
      inputPrice: source.inputPrice,
      outputPrice: source.outputPrice,
      cacheWritePrice: source.cacheWritePrice,
      cacheReadPrice: source.cacheReadPrice,
      supportsVision: source.supportsVision,
      supportsReasoning: source.supportsReasoning,
      supportsPromptCaching: source.supportsPromptCaching,
      reasoningParamStyle: source.reasoningParamStyle,
      reasoningEffortMap: source.reasoningEffortMap,
      modelOptions: source.modelOptions,
      modelOptionValues: source.modelOptionValues,
      metadataSource: source.metadataSource,
      pricingSource: source.pricingSource,
      currency: source.currency,
      metadataSyncedAt: source.metadataSyncedAt,
    });
  }

  function addModel(groupId, patch = {}) {
    if (!groupId) throw new Error('groupId is required');
    const items = readAll();
    const state = readStoredState();
    const source = items.find((i) => (i.groupId || i.id) === groupId)
      || state.channels.find((channel) => (channel.id || channel.groupId) === groupId);
    if (!source) throw new Error(`Provider group ${groupId} not found`);
    const model = String(patch.model || '').trim();
    if (!model) throw new Error('model is required');
    if (items.some((item) => (item.groupId || item.id) === groupId && item.model === model)) {
      throw new Error(`Model ${model} already exists in provider group`);
    }
    return addProvider({
      // 凭证与 provider 归属继承自组内首条记录
      groupId,
      provider: source.provider,
      channelId: source.channelId,
      wireOverride: source.wireOverride,
      authMethod: source.authMethod || 'api_key',
      baseUrl: source.baseUrl,
      // 模型级参数来自 patch；连接和凭证仍继承同组记录。
      name: patch.name || source.name,
      model,
      modelLabel: patch.modelLabel,
      metadataSource: patch.metadataSource,
      pricingSource: patch.pricingSource,
      currency: patch.currency,
      metadataSyncedAt: patch.metadataSyncedAt,
      contextWindow: patch.contextWindow,
      maxOutputTokens: patch.maxOutputTokens,
      modelOptions: normalizeModelOptions(patch.modelOptions),
      modelOptionValues: normalizeModelOptionValues(patch.modelOptionValues),
      longContextInputThreshold: patch.longContextInputThreshold,
      longContextInputPrice: patch.longContextInputPrice,
      longContextCacheReadPrice: patch.longContextCacheReadPrice,
      longContextOutputPrice: patch.longContextOutputPrice,
      inputPrice: patch.inputPrice,
      outputPrice: patch.outputPrice,
      cacheWritePrice: patch.cacheWritePrice,
      cacheReadPrice: patch.cacheReadPrice,
      supportsVision: patch.supportsVision,
      supportsReasoning: patch.supportsReasoning,
      supportsPromptCaching: patch.supportsPromptCaching,
      reasoningParamStyle: patch.reasoningParamStyle,
      reasoningEffortMap: patch.reasoningEffortMap,
      reasoningEffortValues: patch.reasoningEffortValues,
      reasoningDefaultEffort: patch.reasoningDefaultEffort,
      customHeaders: patch.customHeaders ?? source.customHeaders,
    });
  }

  function getDecryptedApiKey(id) {
    const items = readAll();
    const item = items.find((i) => i.id === id);
    if (!item) return null;
    return readApiKey(item);
  }

  // 返回订阅凭据 { tokens }；秘密仅在真实请求路径中通过 Helper 解封。
  function getCredential(id) {
    const items = readAll();
    const item = items.find((i) => i.id === id);
    if (!item) return null;
    return {
      tokens: readOAuthTokens(item),
      authMethod: item.authMethod,
    };
  }

  // 返回 api_key provider 拉列模型所需的请求配置(wire / baseUrl / headers / apiKey)。
  //
  // 复用 resolveChannel 已经拼装好的 headers(含 Authorization / x-api-key /
  // anthropic-version / customHeaders 等),避免在上层重复实现"如何认证 OpenAI 兼容
  // 网关"这套散落逻辑。仅面向 authMethod='api_key';OAuth provider 走各自
  // 的适配器,不通过此方法。
  //
  // 返回 null 的三种情况:
  // - provider 不存在
  // - provider 不是 api_key 认证方式
  // - apiKey 未配置(空字符串)
  function getApiKeyRequestConfig(id) {
    const items = readAll();
    const item = items.find((i) => i.id === id);
    if (!item) return null;
    if (isOAuthAuthMethod(item.authMethod)) return null;
    const apiKey = readApiKey(item);
    if (!apiKey) return null;
    const resolved = resolveChannel({ ...item, apiKey });
    const catalogResolved = resolveModelCatalogRequestConfig({ ...item, apiKey });
    return {
      wire: resolved.wire,
      baseUrl: resolved.baseUrl,
      headers: resolved.headers,
      apiKey,
      // 渠道声明的目录平面覆盖(如 DeepSeek 走 OpenAI 兼容平面拉目录)；
      // 无覆盖的渠道为 undefined，目录行为保持历史不变。
      modelCatalog: catalogResolved.modelCatalogOverride
        ? {
            channelId: catalogResolved.channelId,
            wire: catalogResolved.wire,
            baseUrl: catalogResolved.baseUrl,
            headers: catalogResolved.headers,
          }
        : undefined,
    };
  }

  // 写入/刷新订阅 token 集合。秘密进入统一 Vault，配置文件只保存连接状态元数据。
  // tokens 形如 { access, refresh, expires, accountId }。
  function setOAuthTokens(id, tokens, options = {}) {
    const items = readAll();
    const idx = items.findIndex((i) => i.id === id);
    if (idx < 0) throw new Error(`Provider ${id} not found`);
    const item = items[idx];
    const groupId = groupKey(item);
    syncGroupSecretMetadata(items, groupId, {
      oauthConfigured: Boolean(tokens?.access),
      oauthExpires: typeof tokens?.expires === 'number' ? tokens.expires : undefined,
      oauthAccountId: tokens?.accountId ? String(tokens.accountId) : undefined,
    });
    return withGroupSecretTransaction(
      groupId,
      () => setGroupOAuthTokens(groupId, tokens),
      () => {
        writeAll(items);
        invalidateCatalog(groupId);
        return toView(item);
      },
      { denyPendingOAuth: options.allowPending !== true },
    );
  }

  async function testConnection(id) {
    const items = readAll();
    const item = items.find((i) => i.id === id);
    if (!item) {
      return enrichTestResultWithDiagnostics(
        { success: false, error: retiredBindingCode(id) || 'Provider not found' },
        { connectionId: id, trigger: 'user' },
      );
    }

    const diagnosticContext = {
      connectionId: id,
      configVersion: item.configVersion,
      authMethod: item.authMethod,
      hasApiKey: Boolean(item.apiKeyConfigured),
      baseUrl: item.baseUrl,
      trigger: 'user',
    };

    // 订阅(ChatGPT OAuth)provider 不持有 apiKey；连通性以 OAuth 登录态为准。
    // 真正的远程模型探测走 `llm:models:list`(main 层,含 token 刷新)，此处只判定凭证有效性，
    // 避免存储层反向依赖 provider 网络适配器，也避免对订阅误报 "API key not configured"。
    let result;
    if (isOAuthAuthMethod(item.authMethod)) {
      result = resolveSubscriptionTestResult(oauthStatusOf(item), item.model);
    } else {
      const apiKey = readApiKey(item);
      if (!apiKey) {
        result = enrichTestResultWithDiagnostics(
          { success: false, error: 'API key not configured' },
          { ...diagnosticContext, hasApiKey: false },
        );
      } else {
        const start = Date.now();
        // 错误文本在源头脱敏：API Key 与自定义 Header 值，截断之前完成。
        const secrets = connectionTestSecrets(apiKey, item.customHeaders);
        try {
          const resolved = resolveChannel({ ...item, apiKey });
          if (resolved.wire === 'anthropic-messages') {
            result = await testAnthropic(resolved, item.model, start, providerFetch, secrets);
          } else if (resolved.wire === 'openai-responses') {
            result = await testOpenAIResponses(resolved, item.model, start, providerFetch, secrets);
          } else if (resolved.wire === 'gemini') {
            result = await testGemini(resolved, item.model, start, providerFetch, secrets);
          } else {
            result = await testOpenAI(resolved, item.model, start, providerFetch, secrets);
          }
          result = enrichTestResultWithDiagnostics(result, {
            ...diagnosticContext,
            hasApiKey: true,
          });
        } catch (err) {
          result = enrichTestResultWithDiagnostics(
            {
              success: false,
              error: redactTestCredential(err?.message || 'Connection failed', secrets),
              latencyMs: Date.now() - start,
            },
            {
              ...diagnosticContext,
              hasApiKey: true,
            },
          );
        }
      }
    }

    // 把最近诊断结果写回连接，供服务详情/列表读取。
    withModelConfigLock(configFile, () => {
      const nextItems = readAll();
      const nextItem = nextItems.find((entry) => entry.id === id);
      if (nextItem && result && JSON.stringify(nextItem) === JSON.stringify(item)) {
        const now = new Date().toISOString();
        nextItem.lastCheckedAt = now;
        nextItem.lastDiagnostic = result.diagnostic;
        nextItem.lastErrorCategory = result.errorCategory;
        nextItem.connectionState = result.connectionState || nextItem.connectionState;
        nextItem.connectionStateReason = result.connectionStateReason || nextItem.connectionStateReason;
        if (result.success) nextItem.lastSuccessAt = now;
        nextItem.configVersion = Number(nextItem.configVersion || 0) || 1;
        writeAll(nextItems);
      }
    });

    return result;
  }


  /**
   * Backfill missing price and capability/window fields for saved models from models.dev.
   * Only fills undefined fields; never overwrites existing values.
   */
  async function backfillMissingPricingFromModelsDev({
    fetchImpl,
    registryFetchImpl,
    cachePath,
    timeoutMs,
    cacheTtlMs,
    missRefreshCooldownMs,
    now,
  } = {}) {
    const effectiveFetchImpl = typeof fetchImpl === 'function'
      ? fetchImpl
      : (typeof registryFetchImpl === 'function' ? registryFetchImpl : undefined);
    const registryOptions = {
      fetchImpl: effectiveFetchImpl,
      cachePath,
      timeoutMs,
      cacheTtlMs,
      now,
    };
    let registry = await fetchModelsDevRegistry(registryOptions);
    if (!registry || registry.size === 0) {
      return { updated: 0, examined: 0, skipped: true };
    }

    const snapshotItems = readAll();
    if (effectiveFetchImpl) {
      const hasMiss = snapshotItems.some((item) => (
        canBackfillFromRegistry(item)
        && lookupModelsDevMetadata(registry, item.model ?? item.id, item.baseUrl) === undefined
      ));
      if (hasMiss) {
        const { registry: refreshedRegistry } = await refreshModelsDevRegistryOnMiss({
          ...registryOptions,
          ...(missRefreshCooldownMs !== undefined ? { missRefreshCooldownMs } : {}),
          fallbackRegistry: registry,
        });
        if (refreshedRegistry && refreshedRegistry.size > 0) {
          registry = refreshedRegistry;
        }
      }
    }

    // Avoid acquiring the exclusive model-config write lock when no model needs backfill.
    const needsBackfill = snapshotItems.some((item) => fillMissingPricingFromRegistry(item, registry).changed);
    if (!needsBackfill) {
      return { updated: 0, examined: snapshotItems.length, skipped: false };
    }

    return withModelConfigLock(configFile, () => {
      const items = readAll();
      let updated = 0;
      const nextItems = items.map((item) => {
        const { item: filled, changed } = fillMissingPricingFromRegistry(item, registry);
        if (changed) updated += 1;
        return filled;
      });

      if (updated > 0) writeAll(nextItems);
      return { updated, examined: items.length, skipped: false };
    });
  }


  async function completePrompt({ id, prompt, maxTokens = 400 } = {}) {
    const connectionId = String(id || '').trim();
    const userPrompt = String(prompt || '').trim();
    if (!connectionId) return { success: false, error: 'Provider not found', text: '' };
    if (!userPrompt) return { success: false, error: 'Prompt required', text: '' };

    const items = readAll();
    const item = items.find((entry) => entry.id === connectionId);
    if (!item) return { success: false, error: 'Provider not found', text: '' };

    // One-shot completion is for API-key providers. OAuth/subscription models use the chat runtime.
    if (isOAuthAuthMethod(item.authMethod)) {
      return {
        success: false,
        error: 'Selected model does not support one-shot detection. Choose an API-key model.',
        text: '',
      };
    }

    const apiKey = readApiKey(item);
    if (!apiKey) return { success: false, error: 'API key not configured', text: '' };

    const start = Date.now();
    const tokenLimit = Math.max(64, Math.min(1200, Number(maxTokens) || 400));
    try {
      const resolved = resolveChannel({ ...item, apiKey });
      const fetchImpl = providerFetch;
      let text = '';
      if (resolved.wire === 'anthropic-messages') {
        const res = await fetchImpl(resolved.endpoint, {
          method: 'POST',
          headers: resolved.headers,
          body: JSON.stringify({
            model: item.model,
            max_tokens: tokenLimit,
            messages: [{ role: 'user', content: userPrompt }],
          }),
          signal: AbortSignal.timeout(45000),
        });
        const body = await res.json().catch(() => ({}));
        if (!res.ok) {
          return {
            success: false,
            error: body?.error?.message || `HTTP ${res.status}`,
            text: '',
            latencyMs: Date.now() - start,
          };
        }
        const blocks = Array.isArray(body?.content) ? body.content : [];
        text = blocks.map((block) => block?.text || '').join('').trim();
      } else if (resolved.wire === 'openai-responses') {
        const res = await fetchImpl(resolved.endpoint, {
          method: 'POST',
          headers: resolved.headers,
          body: JSON.stringify({
            model: item.model,
            input: [{ role: 'user', content: [{ type: 'input_text', text: userPrompt }] }],
            max_output_tokens: tokenLimit,
            store: false,
          }),
          signal: AbortSignal.timeout(45000),
        });
        const body = await res.json().catch(() => ({}));
        if (!res.ok) {
          return {
            success: false,
            error: body?.error?.message || `HTTP ${res.status}`,
            text: '',
            latencyMs: Date.now() - start,
          };
        }
        if (typeof body?.output_text === 'string') text = body.output_text;
        else {
          const outputs = Array.isArray(body?.output) ? body.output : [];
          text = outputs
            .flatMap((itemOut) => (Array.isArray(itemOut?.content) ? itemOut.content : []))
            .map((part) => part?.text || '')
            .join('')
            .trim();
        }
      } else if (resolved.wire === 'gemini') {
        const res = await fetchImpl(resolved.testEndpoint || resolved.endpoint, {
          method: 'POST',
          headers: resolved.headers,
          body: JSON.stringify({
            contents: [{ role: 'user', parts: [{ text: userPrompt }] }],
            generationConfig: { maxOutputTokens: tokenLimit },
          }),
          signal: AbortSignal.timeout(45000),
        });
        const body = await res.json().catch(() => ({}));
        if (!res.ok) {
          return {
            success: false,
            error: body?.error?.message || `HTTP ${res.status}`,
            text: '',
            latencyMs: Date.now() - start,
          };
        }
        const parts = body?.candidates?.[0]?.content?.parts;
        text = Array.isArray(parts) ? parts.map((part) => part?.text || '').join('').trim() : '';
      } else {
        const payload = {
          model: item.model,
          messages: [{ role: 'user', content: userPrompt }],
        };
        if (usesMaxCompletionTokens(item.model)) payload.max_completion_tokens = tokenLimit;
        else {
          payload.max_tokens = tokenLimit;
          payload.temperature = 0.2;
        }
        const { res, body } = await postOpenAIChatOnce(fetchImpl, resolved.endpoint, resolved.headers, payload, 45000);
        if (!res.ok) {
          return {
            success: false,
            error: body?.error?.message || `HTTP ${res.status}`,
            text: '',
            latencyMs: Date.now() - start,
          };
        }
        text = String(body?.choices?.[0]?.message?.content || '').trim();
      }
      if (!text) {
        return { success: false, error: 'Empty model response', text: '', latencyMs: Date.now() - start };
      }
      return {
        success: true,
        text,
        model: item.model,
        providerId: item.id,
        latencyMs: Date.now() - start,
      };
    } catch (err) {
      return {
        success: false,
        error: err?.message || String(err),
        text: '',
        latencyMs: Date.now() - start,
      };
    }
  }

  const locked = method => (...args) => withModelConfigLock(configFile, () => method(...args));
  const lockedCredentialRead = method => (id, options) => withModelConfigLock(configFile, () => method(id), options);
  return { resolveCredentialAsync: createPredictionCredentialResolver({ configFile, dataHome: credentialDataHome || getDataHome() }),
    listProviders, listGroups, listChatProviders,
    addProvider: locked(addProvider), addModel: locked(addModel), updateProvider: locked(updateProvider),
    duplicateProvider: locked(duplicateProvider), duplicateModel: locked(duplicateModel),
    removeProvider: locked(removeProvider), removeGroup: locked(removeGroup), setDefault: locked(setDefault),
    getDecryptedApiKey: locked(getDecryptedApiKey), getCredential: lockedCredentialRead(getCredential),
    getApiKeyRequestConfig: lockedCredentialRead(getApiKeyRequestConfig), setOAuthTokens: locked(setOAuthTokens),
    refreshOAuthTokens, testConnection, completePrompt, backfillMissingPricingFromModelsDev };
}

// 连接测试的错误文本在源头脱敏的取值：API Key 与自定义 Header 值。
// 自定义 Header 明文落盘、不走 Vault，网关常用它传令牌，所以与 API Key 同等对待。
// 短于该长度的 Header 值不替换，避免把 default 这类普通取值从报错里抹掉。
const MIN_HEADER_SECRET_LENGTH = 8;

function connectionTestSecrets(apiKey, customHeaders) {
  const headerValues = customHeaders && typeof customHeaders === 'object'
    ? Object.values(customHeaders).map((value) => String(value ?? ''))
    : [];
  // 长的先替换，避免一个值是另一个值的前缀时留下残余。
  return [apiKey, ...headerValues.filter((value) => value.length >= MIN_HEADER_SECRET_LENGTH)]
    .filter(Boolean)
    .sort((a, b) => b.length - a.length);
}

function redactTestCredential(text, secrets) {
  let output = text;
  for (const value of secrets) output = output.replaceAll(value, '[redacted]');
  return output;
}

function openAIProbeBody(model) {
  const body = { model, messages: [{ role: 'user', content: 'hi' }] };
  if (usesMaxCompletionTokens(model)) body.max_completion_tokens = OPENAI_COMPLETION_TOKEN_PROBE;
  else body.max_tokens = 1;
  return body;
}

async function postOpenAIChat(fetchImpl, url, headers, body, timeoutMs) {
  return fetchImpl(url, {
    method: 'POST',
    headers,
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(timeoutMs),
  });
}

async function readResponseJson(res) {
  const raw = await res.text().catch(() => '');
  if (!raw) return { raw, body: {} };
  try {
    return { raw, body: JSON.parse(raw) };
  } catch {
    return { raw, body: {} };
  }
}

async function postOpenAIChatOnce(fetchImpl, url, headers, payload, timeoutMs) {
  let res = await postOpenAIChat(fetchImpl, url, headers, payload, timeoutMs);
  let { raw, body } = await readResponseJson(res);
  if (!res.ok) {
    const adapted = adaptOpenAIChatParamRejection(payload, res.status, raw);
    if (adapted) {
      res = await postOpenAIChat(fetchImpl, url, headers, adapted, timeoutMs);
      ({ raw, body } = await readResponseJson(res));
    }
  }
  return { res, raw, body };
}

async function testOpenAI(resolved, model, start, fetchImpl, secrets) {
  const { res, raw, body } = await postOpenAIChatOnce(
    fetchImpl,
    resolved.endpoint,
    resolved.headers,
    openAIProbeBody(model),
    15000,
  );
  const latencyMs = Date.now() - start;
  if (!res.ok) {
    return { success: false, error: `HTTP ${res.status}: ${redactTestCredential(raw, secrets).slice(0, 200)}`, latencyMs };
  }
  return { success: true, model: body.model || model, latencyMs };
}

async function testOpenAIResponses(resolved, model, start, fetchImpl, secrets) {
  const res = await fetchImpl(resolved.endpoint, {
    method: 'POST',
    headers: resolved.headers,
    body: JSON.stringify({
      model,
      input: [{ role: 'user', content: [{ type: 'input_text', text: 'hi' }] }],
      max_output_tokens: OPENAI_COMPLETION_TOKEN_PROBE,
      store: false,
    }),
    signal: AbortSignal.timeout(15000),
  });
  const latencyMs = Date.now() - start;
  if (!res.ok) {
    const text = await res.text().catch(() => '');
    return { success: false, error: `HTTP ${res.status}: ${redactTestCredential(text, secrets).slice(0, 200)}`, latencyMs };
  }
  const data = await res.json();
  return { success: true, model: data.model || model, latencyMs };
}

async function testAnthropic(resolved, model, start, fetchImpl, secrets) {
  const url = resolved.endpoint;
  const res = await fetchImpl(url, {
    method: 'POST',
    headers: resolved.headers,
    body: JSON.stringify({
      model,
      messages: [{ role: 'user', content: 'hi' }],
      max_tokens: 1,
    }),
    signal: AbortSignal.timeout(15000),
  });
  const latencyMs = Date.now() - start;
  if (!res.ok) {
    const text = await res.text().catch(() => '');
    return { success: false, error: `HTTP ${res.status}: ${redactTestCredential(text, secrets).slice(0, 200)}`, latencyMs };
  }
  const data = await res.json();
  return { success: true, model: data.model || model, latencyMs };
}

async function testGemini(resolved, model, start, fetchImpl, secrets) {
  const res = await fetchImpl(resolved.testEndpoint || resolved.endpoint, {
    method: 'POST',
    headers: resolved.headers,
    body: JSON.stringify({
      contents: [{ role: 'user', parts: [{ text: 'hi' }] }],
    }),
    signal: AbortSignal.timeout(15000),
  });
  const latencyMs = Date.now() - start;
  if (!res.ok) {
    const text = await res.text().catch(() => '');
    const origin = new URL(res.url || resolved.testEndpoint || resolved.endpoint).origin;
    if (res.status === 429 && origin === 'https://generativelanguage.googleapis.com') {
      const gemini = classifyGemini429(text);
      return { success: false, error: gemini.errorCategory, ...gemini, latencyMs };
    }
    return { success: false, error: `HTTP ${res.status}: ${redactTestCredential(text, secrets).slice(0, 200)}`, latencyMs };
  }
  await res.json().catch(() => ({}));
  return { success: true, model, latencyMs };
}
