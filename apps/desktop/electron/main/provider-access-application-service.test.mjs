import assert from 'node:assert/strict';
import test from 'node:test';
import { createProviderAccessApplicationService } from './provider-access-application-service.mjs';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function createHarness(overrides = {}) {
  const calls = [];
  let providers = [{ id: 'p1', authMethod: 'oauth_chatgpt', model: 'gpt-5', isDefault: true }];
  const credentialById = new Map();
  const sessions = [];
  const defaultOperations = {
    startBrowserLogin() {
      const session = { ...deferred(), cancel() { calls.push(['cancel-session']); } };
      sessions.push(session);
      return session;
    },
    startGrokOAuthLogin() { throw new Error('unexpected_grok_login'); },
    ensureFreshTokens: async (tokens) => ({ tokens, refreshed: false }),
    ensureFreshGrokTokens: async (tokens) => ({ tokens, refreshed: false }),
    listModelCatalogForChannel: async () => ({ models: [{ id: 'remote' }], source: 'remote' }),
    listGrokBuildModels: async () => ({ models: [], source: 'remote' }),
    resolveChannel: (config) => ({ ...config, headers: { Authorization: 'Bearer secret' }, wire: 'openai' }),
  };
  const service = createProviderAccessApplicationService({
    listAccountModels: async () => ({success:true, models:[{id:'gpt-5'}],source:'remote'}),
    fetchQuota: async (id, force) => ({ id, force }),
    listProviders: () => providers.map((provider) => ({ ...provider })),
    addProvider: (draft) => {
      const provider = { id: `p${providers.length + 1}`, ...draft };
      providers.push(provider);
      calls.push(['add', provider.id]);
      return { ...provider };
    },
    updateProvider: (id, patch) => {
      const index = providers.findIndex((provider) => provider.id === id);
      if (index < 0) return null;
      providers[index] = { ...providers[index], ...patch };
      calls.push(['update', id, patch]);
      return { ...providers[index] };
    },
    removeProvider: (id) => {
      providers = providers.filter((provider) => provider.id !== id);
      calls.push(['remove', id]);
    },
    getCredential: (id) => credentialById.get(id) ?? null,
    setOAuthTokens: (id, tokens) => {
      const provider = providers.find((entry) => entry.id === id);
      credentialById.set(id, { authMethod: provider?.authMethod, tokens });
      calls.push(['tokens', id]);
    },
    refreshOAuthTokens: async (id, tokens, refresh) => {
      const result = await refresh(tokens);
      if (result.refreshed) credentialById.set(id, { ...credentialById.get(id), tokens: result.tokens });
      calls.push(['refresh', id]);
      return result;
    },
    getApiKeyRequestConfig: (id) => ({ id, baseUrl: 'https://example.test', apiKey: 'secret' }),
    fetchWithRecovery: async () => ({ ok: true }),
    openExternal: async (url) => calls.push(['open', url]),
    writeClipboard: (text) => calls.push(['clipboard', text]),
    sendOAuthEvent: (caller, channel, payload) => calls.push(['event', caller, channel, payload]),
    recordBaseline: (reason, provider) => calls.push(['baseline', reason, provider.id]),
    wait: async (duration) => calls.push(['wait', duration]),
    now: () => '2026-08-01T00:00:00.000Z',
    reportProjectResolutionError: (error) => calls.push(['project-error', error.message]),
    operations: { ...defaultOperations, ...overrides.operations },
    ...overrides.ports,
  });
  return { service, calls, sessions, credentialById, getProviders: () => providers };
}

test('provider access forwards quota and model discovery modes', async () => {
  const { service, credentialById } = createHarness();
  assert.deepEqual(await service.quota('p1', true), { id: 'p1', force: true });
  credentialById.set('p1', { authMethod: 'oauth_chatgpt', tokens: { access: 'token' } });
  assert.deepEqual(await service.listModels('p1'), {
    success: true,
    models: [{ id: 'gpt-5' }],
    source: 'remote',
  });
  assert.deepEqual(await service.fetchModels({ channelId: 'openai', apiKey: 'secret' }), {
    success: true,
    models: [{ id: 'remote' }],
    source: 'remote',
  });
});

test('OAuth creates a draft only after token success and records its baseline', async () => {
  const { service, sessions, calls, getProviders } = createHarness();
  const resultPromise = service.startOAuth({ id: 7 }, {
    draft: { authMethod: 'oauth_chatgpt', model: 'gpt-5' },
  });
  sessions[0].resolve({ access: 'token' });
  const result = await resultPromise;
  assert.equal(result.success, true);
  assert.equal(getProviders().length, 2);
  assert.deepEqual(calls, [
    ['add', 'p2'],
    ['tokens', 'p2'],
    ['baseline', 'oauth_login', 'p2'],
  ]);
});

test('OAuth rolls back a newly created provider when token persistence fails', async () => {
  const { service, sessions, calls, getProviders } = createHarness({
    ports: {
      setOAuthTokens: () => { throw new Error('persist_failed'); },
    },
  });
  const resultPromise = service.startOAuth({}, {
    draft: { authMethod: 'oauth_chatgpt', model: 'gpt-5' },
  });
  sessions[0].resolve({ access: 'token' });
  assert.deepEqual(await resultPromise, { success: false, error: 'persist_failed' });
  assert.equal(getProviders().length, 1);
  assert.deepEqual(calls, [['add', 'p2'], ['remove', 'p2']]);
});

test('starting another OAuth session cancels the previous one before replacement', async () => {
  const { service, sessions, calls } = createHarness();
  const first = service.startOAuth({}, { id: 'p1' });
  await Promise.resolve();
  const second = service.startOAuth({}, { id: 'p1' });
  sessions[0].reject(new Error('cancelled'));
  await first;
  await Promise.resolve();
  assert.deepEqual(calls.slice(0, 2), [['cancel-session'], ['wait', 200]]);
  sessions[1].resolve({ access: 'new-token' });
  await second;
});

test('pending OAuth open and cancel are fail-safe', async () => {
  const { service } = createHarness();
  assert.deepEqual(await service.openPendingOAuth(), {
    success: false,
    error: 'oauth_pending_url_unavailable',
  });
  assert.deepEqual(service.cancelOAuth(), { success: true });
});

test('api_key model discovery passes the fallback envelope through unchanged', async () => {
  const { service } = createHarness({
    ports: {
      listProviders: () => [{ id: 'p1', authMethod: 'api_key', channelId: 'deepseek' }],
      getApiKeyRequestConfig: (id) => ({
        id,
        wire: 'anthropic-messages',
        baseUrl: 'https://api.deepseek.com/anthropic',
        headers: { 'x-api-key': 'k' },
        apiKey: 'k',
        modelCatalog: {
          channelId: 'deepseek',
          wire: 'openai-chat',
          baseUrl: 'https://api.deepseek.com',
          headers: { Authorization: 'Bearer k' },
        },
      }),
    },
    operations: {
      listModelCatalogForChannel: async (requestConfig) => {
        if (requestConfig?.modelCatalog?.channelId !== 'deepseek') {
          throw new Error('expected the persisted api_key request config to carry the catalog override');
        }
        return {
          models: [{ id: 'deepseek-chat' }, { id: 'deepseek-reasoner' }],
          source: 'fallback',
          error: 'models list failed: HTTP 404 not found',
        };
      },
    },
  });
  const result = await service.listModels('p1');
  assert.equal(result.success, true);
  assert.equal(result.source, 'fallback');
  assert.equal(result.error, 'models list failed: HTTP 404 not found');
  assert.deepEqual(result.models.map((model) => model.id), ['deepseek-chat', 'deepseek-reasoner']);
});

test('api_key model discovery keeps plain failure for channels without a catalog override', async () => {
  const { service } = createHarness({
    ports: {
      listProviders: () => [{ id: 'p1', authMethod: 'api_key', channelId: 'openai' }],
      getApiKeyRequestConfig: (id) => ({
        id,
        wire: 'openai-chat',
        baseUrl: 'https://gateway.example/v1',
        headers: { Authorization: 'Bearer k' },
        apiKey: 'k',
      }),
    },
    operations: {
      listModelCatalogForChannel: async () => {
        throw new Error('models list failed: HTTP 500 boom');
      },
    },
  });
  const result = await service.listModels('p1');
  assert.deepEqual(result, {
    success: false,
    models: [],
    error: 'models list failed: HTTP 500 boom',
  });
});

test('form fetchModels uses the channel-declared catalog plane for deepseek', async () => {
  let seenRequestConfig = null;
  const { service } = createHarness({
    operations: {
      resolveChannel: (config) => ({
        ...config,
        wire: 'anthropic-messages',
        baseUrl: 'https://api.deepseek.com/anthropic',
        headers: { 'x-api-key': 'form-key' },
      }),
      resolveModelCatalogRequestConfig: (config) => {
        if (config?.channelId !== 'deepseek' || config?.apiKey !== 'form-key') {
          throw new Error('expected form config to flow into the catalog plane resolution');
        }
        return {
          channelId: 'deepseek',
          wire: 'openai-chat',
          baseUrl: 'https://api.deepseek.com',
          headers: { Authorization: 'Bearer form-key' },
          modelCatalogOverride: true,
        };
      },
      listModelCatalogForChannel: async (requestConfig) => {
        seenRequestConfig = requestConfig;
        if (requestConfig?.modelCatalog?.channelId !== 'deepseek'
          || requestConfig?.modelCatalog?.baseUrl !== 'https://api.deepseek.com') {
          throw new Error('expected form fetchModels to carry the deepseek catalog plane override');
        }
        return {
          models: [{ id: 'deepseek-chat' }, { id: 'deepseek-reasoner' }],
          source: 'remote',
        };
      },
    },
  });
  const result = await service.fetchModels({
    channelId: 'deepseek',
    authMethod: 'api_key',
    apiKey: 'form-key',
    baseUrl: 'https://api.deepseek.com/anthropic',
  });
  assert.equal(result.success, true);
  assert.equal(result.source, 'remote');
  assert.equal(seenRequestConfig.baseUrl, 'https://api.deepseek.com/anthropic');
  assert.equal(seenRequestConfig.wire, 'anthropic-messages');
  assert.deepEqual(seenRequestConfig.modelCatalog, {
    channelId: 'deepseek',
    wire: 'openai-chat',
    baseUrl: 'https://api.deepseek.com',
    headers: { Authorization: 'Bearer form-key' },
  });
});

test('form fetchModels keeps plain remote behavior for gateways without a declared catalog plane', async () => {
  const { service } = createHarness({
    operations: {
      listModelCatalogForChannel: async (requestConfig) => {
        if (requestConfig?.modelCatalog !== undefined) {
          throw new Error('expected no catalog override for gateways without a declared catalog plane');
        }
        throw new Error('models list failed: HTTP 500 boom');
      },
    },
  });
  const result = await service.fetchModels({
    channelId: 'openai',
    authMethod: 'api_key',
    apiKey: 'form-key',
    baseUrl: 'https://gateway.example/v1',
  });
  assert.deepEqual(result, {
    success: false,
    models: [],
    error: 'models list failed: HTTP 500 boom',
  });
});

test('ChatGPT list passes only identity and intent to Core without desktop credentials', async () => {
  const reply = { success: true, models: [{ id: 'gpt-6.9-future' }], source: 'cache', stale: true, fetchedAt: 10 };
  const { service } = createHarness({ ports: {
    getCredential: () => assert.fail('desktop token lookup'),
    listAccountModels: async request => { assert.deepEqual(request, { id: 'p1', force: true }); return reply; },
  } });
  assert.deepEqual(await service.listModels('p1', true), reply);
});

test('api_key listModels and fetchModels forward registryFetchImpl and registryCachePath', async () => {
  const seen = [];
  const registryFetchImpl = async () => ({ ok: true, json: async () => ({}) });
  const registryCachePath = '/tmp/peer-test/cache/models-dev-registry.json';
  const { service } = createHarness({
    ports: {
      listProviders: () => [{ id: 'p1', authMethod: 'api_key', channelId: 'openai' }],
      getApiKeyRequestConfig: (id) => ({
        id,
        wire: 'openai-chat',
        baseUrl: 'https://api.openai.com/v1',
        headers: { Authorization: 'Bearer k' },
        apiKey: 'k',
      }),
      registryFetchImpl,
      registryCachePath,
    },
    operations: {
      listModelCatalogForChannel: async (requestConfig) => {
        seen.push(requestConfig);
        return { models: [{ id: 'gpt-6.3-astra' }], source: 'remote' };
      },
    },
  });

  const listed = await service.listModels('p1');
  assert.equal(listed.success, true);
  const fetched = await service.fetchModels({
    channelId: 'openai',
    authMethod: 'api_key',
    apiKey: 'form-key',
    baseUrl: 'https://api.openai.com/v1',
  });
  assert.equal(fetched.success, true);
  assert.equal(seen.length, 2);
  for (const requestConfig of seen) {
    assert.equal(requestConfig.registryFetchImpl, registryFetchImpl);
    assert.equal(requestConfig.registryCachePath, registryCachePath);
  }
});
