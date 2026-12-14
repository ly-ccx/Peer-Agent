import { retiredModelConfigCode } from './host-runtime/storage.mjs';
import { startBrowserLogin } from './llm-oauth/openai-oauth.mjs';
import { startGrokOAuthLogin, ensureFreshGrokTokens } from './llm-oauth/grok-oauth.mjs';
import { listModelCatalogForChannel } from './provider-adapters/openai-model-catalog.mjs';
import { listGrokBuildModels } from './provider-adapters/grok-build-model-catalog.mjs';
import { resolveChannel, resolveModelCatalogRequestConfig } from './provider-channels.mjs';

function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

const DEFAULT_OPERATIONS = Object.freeze({
  startBrowserLogin,
  startGrokOAuthLogin,
  ensureFreshGrokTokens,
  listModelCatalogForChannel,
  listGrokBuildModels,
  resolveChannel,
  resolveModelCatalogRequestConfig,
});

export function createProviderAccessApplicationService({
  fetchQuota,
  listAccountModels,
  listProviders,
  addProvider,
  updateProvider,
  removeProvider,
  getCredential,
  setOAuthTokens,
  refreshOAuthTokens,
  getApiKeyRequestConfig,
  fetchWithRecovery,
  registryFetchImpl,
  registryCachePath,
  openExternal,
  writeClipboard,
  sendOAuthEvent,
  recordBaseline,
  wait = (durationMs) => new Promise((resolve) => setTimeout(resolve, durationMs)),
  operations = {},
} = {}) {
  const ports = {
    fetchQuota: assertFunction(fetchQuota, 'fetchQuota'),
    listProviders: assertFunction(listProviders, 'listProviders'),
    addProvider: assertFunction(addProvider, 'addProvider'),
    updateProvider: assertFunction(updateProvider, 'updateProvider'),
    removeProvider: assertFunction(removeProvider, 'removeProvider'),
    getCredential: assertFunction(getCredential, 'getCredential'),
    setOAuthTokens: assertFunction(setOAuthTokens, 'setOAuthTokens'),
    refreshOAuthTokens: assertFunction(refreshOAuthTokens, 'refreshOAuthTokens'),
    getApiKeyRequestConfig: assertFunction(getApiKeyRequestConfig, 'getApiKeyRequestConfig'),
    fetchWithRecovery: assertFunction(fetchWithRecovery, 'fetchWithRecovery'),
    openExternal: assertFunction(openExternal, 'openExternal'),
    writeClipboard: assertFunction(writeClipboard, 'writeClipboard'),
    sendOAuthEvent: assertFunction(sendOAuthEvent, 'sendOAuthEvent'),
    recordBaseline: assertFunction(recordBaseline, 'recordBaseline'),
    wait: assertFunction(wait, 'wait'),
  };
  const ops = Object.freeze({ ...DEFAULT_OPERATIONS, ...operations });
  const registryCatalogOptions = Object.freeze({
    ...(typeof registryFetchImpl === 'function' ? { registryFetchImpl } : {}),
    ...(typeof registryCachePath === 'string' && registryCachePath ? { registryCachePath } : {}),
  });
  let activeOAuthLogin = null;
  let activeOAuthVerificationUrl = null;

  function providerById(id) {
    return ports.listProviders().find((provider) => provider.id === id) ?? null;
  }

  function cancelActiveOAuth() {
    if (activeOAuthLogin) {
      try { activeOAuthLogin.cancel(); } catch {}
      activeOAuthLogin = null;
    }
    activeOAuthVerificationUrl = null;
  }

  async function startOAuth(caller, params = {}) {
    const id = params?.id ?? null;
    const draft = params?.draft ?? null;
    if (!id && !draft) throw new Error('provider id or draft required');
    const existing = id ? providerById(id) : null;
    const authMethod = draft?.authMethod || existing?.authMethod || 'oauth_chatgpt';
    if ((!draft && !existing) || retiredModelConfigCode(draft) || !['oauth_chatgpt', 'oauth_grok'].includes(authMethod)) {
      throw new Error(`unsupported_oauth_method:${authMethod}`);
    }
    if (activeOAuthLogin) {
      cancelActiveOAuth();
      await ports.wait(200);
    }

    const session = authMethod === 'oauth_grok'
        ? ops.startGrokOAuthLogin({
          fetchImpl: (url, init) => ports.fetchWithRecovery(url, init, {
            provider: 'grok',
            model: 'oauth',
            maxRetries: 1,
          }),
          openExternal: async (url) => {
            activeOAuthVerificationUrl = url;
            await ports.openExternal(url);
          },
          onPending: (pending) => {
            activeOAuthVerificationUrl = pending.verificationUrl;
            ports.writeClipboard(pending.userCode);
            ports.sendOAuthEvent(caller, 'llm:oauth:pending', pending);
          },
          onTokenReady: () => ports.sendOAuthEvent(caller, 'llm:oauth:authorized'),
        })
        : ops.startBrowserLogin();

    activeOAuthLogin = session;
    let createdId = null;
    try {
      const tokens = await session.promise;
      const targetId = id ?? (createdId = ports.addProvider({ ...draft, authMethod }).id);
      ports.setOAuthTokens(targetId, tokens, { allowPending: true });
      let provider = providerById(targetId);
      let models = null;

      if (authMethod === 'oauth_grok') {
        const catalog = await ops.listGrokBuildModels(tokens.access, { baseUrl: provider?.baseUrl });
        models = catalog.models;
        const preferred = models.find((model) => model.id === 'grok-4.5') ?? models[0] ?? null;
        if (preferred && provider?.model !== preferred.id) {
          provider = ports.updateProvider(targetId, {
            model: preferred.id,
            contextWindow: preferred.contextWindow,
            supportsVision: preferred.supportsVision,
            supportsReasoning: preferred.supportsReasoning,
          });
        }
      }
      if (authMethod === 'oauth_chatgpt' && listAccountModels) {
        void listModels(targetId);
      }
      if (provider) ports.recordBaseline('oauth_login', provider);
      return { success: true, provider, models };
    } catch (error) {
      if (createdId) {
        try { ports.removeProvider(createdId); } catch {}
      }
      return { success: false, error: error?.message || 'oauth_login_failed' };
    } finally {
      if (activeOAuthLogin === session) {
        activeOAuthLogin = null;
        activeOAuthVerificationUrl = null;
      }
    }
  }

  async function openPendingOAuth() {
    if (!activeOAuthLogin || !activeOAuthVerificationUrl) {
      return { success: false, error: 'oauth_pending_url_unavailable' };
    }
    try {
      await ports.openExternal(activeOAuthVerificationUrl);
      return { success: true };
    } catch (error) {
      return { success: false, error: error?.message || 'oauth_open_browser_failed' };
    }
  }

  async function listModels(id, force = false) {
    if (!id) throw new Error('provider id required');
    try {
      const provider = providerById(id);
      if (provider?.authMethod === 'oauth_chatgpt' && listAccountModels) {
        try {
          return await listAccountModels({ id: provider.groupId || id, force: force === true });
        } catch {
          return { success: false, models: [], error: 'subscription_catalog_unavailable' };
        }
      }
      const credential = ports.getCredential(id);
      const authMethod = credential?.authMethod || provider?.authMethod || 'oauth_chatgpt';
      if (authMethod === 'api_key') {
        const requestConfig = ports.getApiKeyRequestConfig(id);
        if (!requestConfig) return { success: false, models: [], error: 'api_key_not_configured' };
        // 渠道声明目录平面覆盖(如 DeepSeek)时由统一入口切平面并按需兜底；
        // 其余渠道与历史行为一致，失败原样报错。
        const { models, source, error } = await ops.listModelCatalogForChannel({
          ...requestConfig,
          ...registryCatalogOptions,
        });
        return { success: true, models, source, ...(error ? { error } : {}) };
      }
      const tokens = credential?.tokens || null;
      if (!tokens?.access) return { success: false, models: [], error: 'oauth_not_logged_in' };
      if (authMethod !== 'oauth_grok') return { success: false, models: [], error: 'subscription_catalog_unavailable' };
      const { tokens: fresh } = await ports.refreshOAuthTokens(id, tokens, ops.ensureFreshGrokTokens);
      const { models, source, error } = await ops.listGrokBuildModels(fresh.access, { baseUrl: provider?.baseUrl });
      return { success: true, models, source, error };
    } catch (error) {
      if (error?.message === 'model_config_lock_busy') {
        // A credential and endpoint must come from the same transaction.
        // During contention, the local catalog can use public configuration alone.
        const providers = ports.listProviders();
        const current = providers.find(row => row.id === id);
        if (!current) return { success: false, models: [], error: 'provider_not_found' };
        const group = current.groupId || current.id;
        const models = new Map();
        for (const row of providers) {
          if ((row.groupId || row.id) === group && row.model && !models.has(row.model)) {
            models.set(row.model, { id: row.model, label: row.modelLabel || row.model });
          }
        }
        return { success: true, models: [...models.values()], source: 'local' };
      }
      return { success: false, models: [], error: error?.message || 'models_list_failed' };
    }
  }

  async function fetchModels(config) {
    if (!config) return { success: false, models: [], error: 'config_required' };
    const retired = retiredModelConfigCode(config);
    if (retired) return { success: false, models: [], error: retired };
    try {
      const resolved = ops.resolveChannel({
        channelId: config.channelId,
        wireOverride: config.wireOverride,
        authMethod: 'api_key',
        baseUrl: config.baseUrl,
        apiKey: config.apiKey,
        customHeaders: config.customHeaders,
      });
      // 与已落盘渠道(listModels 路径)共用目录平面判定：
      // channelId 指向声明目录平面的渠道(如 DeepSeek)时同样切平面并按需兜底；
      // 自定义网关(仅传 baseUrl)不带覆盖，保持纯远程行为。
      const catalogConfig = ops.resolveModelCatalogRequestConfig({
        channelId: config.channelId,
        authMethod: 'api_key',
        baseUrl: config.baseUrl,
        apiKey: config.apiKey,
        customHeaders: config.customHeaders,
      });
      const { models, source, error } = await ops.listModelCatalogForChannel({
        baseUrl: resolved.baseUrl,
        headers: resolved.headers,
        wire: resolved.wire,
        apiKey: config.apiKey,
        modelCatalog: catalogConfig.modelCatalogOverride
          ? {
              channelId: catalogConfig.channelId,
              wire: catalogConfig.wire,
              baseUrl: catalogConfig.baseUrl,
              headers: catalogConfig.headers,
            }
          : undefined,
        ...registryCatalogOptions,
      });
      return { success: true, models, source, ...(error ? { error } : {}) };
    } catch (error) {
      return { success: false, models: [], error: error?.message || 'models_fetch_failed' };
    }
  }

  return Object.freeze({
    quota: (id, force = false) => ports.fetchQuota(id, Boolean(force)),
    startOAuth,
    openPendingOAuth,
    cancelOAuth() {
      cancelActiveOAuth();
      return { success: true };
    },
    listModels,
    fetchModels,
    dispose: cancelActiveOAuth,
  });
}
