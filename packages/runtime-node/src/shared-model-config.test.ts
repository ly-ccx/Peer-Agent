import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import {
  getSharedModelConfigPath,
  loadSharedModelMetadata,
  loadSharedModelMetadataList,
  normalizeReasoningEffortLevels,
  loadSharedModelSelection,
  selectDesktopDefaultProvider,
  type ChatGptOAuthTokens,
  type SharedModelCredentialStore,
} from './shared-model-config.ts';

function createCredentialStore(initial?: {
  readonly apiKeys?: Readonly<Record<string, string>>;
  readonly oauthTokens?: Readonly<Record<string, ChatGptOAuthTokens>>;
}): {
  readonly store: SharedModelCredentialStore;
  readonly apiKeys: Map<string, string>;
  readonly oauthTokens: Map<string, ChatGptOAuthTokens>;
  readonly reads: { apiKey: number; oauth: number };
} {
  const apiKeys = new Map(Object.entries(initial?.apiKeys ?? {}));
  const oauthTokens = new Map(Object.entries(initial?.oauthTokens ?? {}));
  const reads = { apiKey: 0, oauth: 0 };
  return {
    apiKeys,
    oauthTokens,
    reads,
    store: {
      getApiKey(credentialId) {
        reads.apiKey += 1;
        return apiKeys.get(credentialId) ?? null;
      },
      getOAuthTokens(credentialId) {
        reads.oauth += 1;
        return oauthTokens.get(credentialId) ?? null;
      },
      setOAuthTokens(credentialId, tokens) {
        if (tokens) oauthTokens.set(credentialId, tokens);
        else oauthTokens.delete(credentialId);
      },
    },
  };
}

test('selectDesktopDefaultProvider follows the configured Desktop default', () => {
  const providers = [
    {
      id: 'api-1',
      groupId: 'group-api',
      model: 'gpt-api',
      enabled: true,
      isDefault: false,
      apiKeyConfigured: true,
    },
    {
      id: 'oauth-1',
      groupId: 'group-oauth',
      model: 'gpt-oauth',
      enabled: true,
      isDefault: true,
      authMethod: 'oauth_chatgpt' as const,
      oauthConfigured: true,
    },
  ];
  assert.equal(selectDesktopDefaultProvider(providers)?.id, 'oauth-1');
});

test('shared model readers skip retired defaults without consulting their credential slots', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-retired-model-'));
  try {
    const config = getSharedModelConfigPath(userDataPath);
    const local = { id: 'old-local', groupId: 'old-local', channelId: 'qoder', authMethod: 'qoder_local_auth' };
    const subscription = { id: 'old-subscription', groupId: 'old-subscription', channelId: 'google-ai', authMethod: 'oauth_google' };
    const active = { id: 'current', groupId: 'current', channelId: 'google-ai', authMethod: 'api_key', apiKeyConfigured: true };
    const models = [
      { id: 'retired-local', groupId: local.id, model: 'retired', isDefault: true },
      { id: 'retired-subscription', groupId: subscription.id, model: 'retired', isDefault: true },
      { id: 'active-gemini', groupId: active.id, model: 'gemini-2.5-flash' },
    ];
    const flat = [local, subscription, active].map((channel, i) => ({ ...channel, ...models[i] }));
    for (const state of [flat, { version: 2, channels: [local, subscription, active], models }]) {
      const contents = JSON.stringify(state);
      writeFileSync(config, contents);
      const credentials = createCredentialStore({ apiKeys: { current: 'synthetic-key' } });
      const options = { userDataPath, credentialStore: credentials.store };
      assert.deepEqual(loadSharedModelMetadataList(options).map(model => model.model), ['gemini-2.5-flash']);
      for (const credentialId of [local.id, subscription.id]) {
        assert.equal(loadSharedModelSelection({ ...options, credentialId }), null);
      }
      assert.deepEqual(credentials.reads, { apiKey: 0, oauth: 0 });
      const selected = loadSharedModelSelection(options);
      assert.equal(selected?.model, 'gemini-2.5-flash');
      assert.equal(selected?.authMethod, 'api_key');
      assert.equal(selected?.apiKey, 'synthetic-key');
      assert.deepEqual(credentials.reads, { apiKey: 1, oauth: 0 });
      assert.equal(readFileSync(config, 'utf8'), contents);
    }
  } finally {
    rmSync(userDataPath, { force: true, recursive: true });
  }
});

test('loadSharedModelMetadata reads only non-sensitive metadata', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-model-'));
  try {
    const configFile = getSharedModelConfigPath(userDataPath);
    writeFileSync(configFile, JSON.stringify([{
      id: 'provider-1',
      groupId: 'credential-group',
      name: 'Desktop provider',
      provider: 'openai',
      model: 'gpt-shared',
      modelLabel: 'GPT Shared Label',
      baseUrl: 'https://models.example/v1',
      enabled: true,
      isDefault: true,
      apiKeyConfigured: true,
    }]));
    const credentials = createCredentialStore({
      apiKeys: { 'credential-group': 'must-not-be-read' },
    });

    const metadata = loadSharedModelMetadata({
      userDataPath,
      credentialStore: credentials.store,
    });
    assert.equal(metadata?.model, 'gpt-shared');
    assert.equal(metadata?.modelLabel, 'GPT Shared Label');
    assert.equal(metadata?.credentialId, 'credential-group');
    assert.equal(metadata?.credentialStored, true);
    // No Desktop levels → BASE fallback; Desktop's resolver prefers high.
    assert.deepEqual(metadata?.supportedReasoningEfforts, ['off', 'low', 'default', 'high']);
    assert.equal(metadata?.defaultReasoningEffort, 'high');
    assert.deepEqual(credentials.reads, { apiKey: 0, oauth: 0 });
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('shared metadata uses reasoningEffortMap keys when levels were not persisted', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-effort-map-'));
  try {
    writeFileSync(getSharedModelConfigPath(userDataPath), JSON.stringify([{
      id: 'provider-map',
      model: 'deepseek-v4.1-flash',
      apiKeyConfigured: true,
      supportsReasoning: true,
      reasoningEffortMap: { off: 'none', low: 'low', high: 'high', max: 'max' },
    }]));
    const metadata = loadSharedModelMetadata({ userDataPath });
    assert.deepEqual(metadata?.supportedReasoningEfforts, ['off', 'low', 'high', 'max']);
    assert.equal(metadata?.defaultReasoningEffort, 'high');
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('shared metadata keeps persisted reasoning levels ahead of the effort map', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-effort-levels-'));
  try {
    writeFileSync(getSharedModelConfigPath(userDataPath), JSON.stringify([{
      id: 'provider-levels',
      model: 'deepseek-v4.1-flash',
      apiKeyConfigured: true,
      reasoningEffortLevels: ['off', 'low'],
      reasoningEffortMap: { off: 'none', low: 'low', high: 'high', max: 'max' },
    }]));
    const metadata = loadSharedModelMetadata({ userDataPath });
    assert.deepEqual(metadata?.supportedReasoningEfforts, ['off', 'low']);
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('shared metadata preserves context choices and selected values without reading secrets', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-options-'));
  try {
    const modelOptions = [{ id: 'context', label: 'Context', defaultValue: 'small', choices: [
      { value: 'small', label: '32K', contextWindow: 32768 },
      { value: 'large', label: '128K', contextWindow: 131072, inputTokenLimit: 120000, requestValue: true },
    ] }];
    const modelOptionValues = { context: 'large' };
    writeFileSync(getSharedModelConfigPath(userDataPath), JSON.stringify([{
      id: 'provider-options', model: 'test', apiKeyConfigured: true,
      modelOptions, modelOptionValues,
    }]));
    const metadata = loadSharedModelMetadataList({ userDataPath });
    assert.equal(metadata.length, 1);
    assert.deepEqual(metadata[0]?.modelOptions, modelOptions);
    assert.deepEqual(metadata[0]?.modelOptionValues, modelOptionValues);
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('loadSharedModelSelection resolves an API key by provider group', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-api-'));
  try {
    const configFile = getSharedModelConfigPath(userDataPath);
    writeFileSync(configFile, JSON.stringify([{
      id: 'provider-1',
      groupId: 'credential-group',
      name: 'Desktop provider',
      provider: 'openai',
      model: 'gpt-shared',
      enabled: true,
      isDefault: true,
      apiKeyConfigured: true,
    }]));
    const credentials = createCredentialStore({
      apiKeys: { 'credential-group': 'desktop-secret' },
    });

    const selection = loadSharedModelSelection({
      userDataPath,
      credentialStore: credentials.store,
    });
    assert.equal(selection?.credentialId, 'credential-group');
    assert.equal(selection?.apiKey, 'desktop-secret');
    assert.equal(credentials.reads.apiKey, 1);
    assert.equal(readFileSync(configFile, 'utf8').includes('desktop-secret'), false);
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('loadSharedModelSelection persists OAuth tokens in the credential store and metadata only in JSON', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-oauth-'));
  try {
    const configFile = getSharedModelConfigPath(userDataPath);
    writeFileSync(configFile, JSON.stringify([{
      id: 'oauth-1',
      groupId: 'oauth-group',
      name: 'ChatGPT subscription',
      provider: 'openai',
      authMethod: 'oauth_chatgpt',
      model: 'gpt-5.5',
      baseUrl: 'https://chatgpt.com/backend-api/codex',
      enabled: true,
      isDefault: true,
      oauthConfigured: true,
    }]));
    const oldTokens = { access: 'old-access', refresh: 'refresh', expires: 123 };
    const nextTokens = {
      access: 'new-access',
      refresh: 'new-refresh',
      expires: 456,
      accountId: 'acct-1',
    };
    const credentials = createCredentialStore({
      oauthTokens: { 'oauth-group': oldTokens },
    });

    const selection = loadSharedModelSelection({
      userDataPath,
      credentialStore: credentials.store,
    });
    assert.equal(selection?.oauthTokens?.access, 'old-access');
    selection?.persistOAuthTokens(nextTokens);

    assert.deepEqual(credentials.oauthTokens.get('oauth-group'), nextTokens);
    const persistedText = readFileSync(configFile, 'utf8');
    const [persisted] = JSON.parse(persistedText) as Array<Record<string, unknown>>;
    assert.equal(persisted.oauthConfigured, true);
    assert.equal(persisted.oauthExpires, 456);
    assert.equal(persisted.oauthAccountId, 'acct-1');
    assert.equal(Object.hasOwn(persisted, 'oauthTokens'), false);
    assert.equal(persistedText.includes('new-access'), false);
    assert.equal(persistedText.includes('new-refresh'), false);
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('OAuth metadata write failure restores the previous credential', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-rollback-'));
  try {
    const configFile = getSharedModelConfigPath(userDataPath);
    writeFileSync(configFile, JSON.stringify([{
      id: 'oauth-1',
      groupId: 'oauth-group',
      provider: 'openai',
      authMethod: 'oauth_chatgpt',
      model: 'gpt-5.5',
      enabled: true,
      isDefault: true,
      oauthConfigured: true,
    }]));
    const oldTokens = { access: 'old-access', refresh: 'old-refresh' };
    const credentials = createCredentialStore({
      oauthTokens: { 'oauth-group': oldTokens },
    });
    const selection = loadSharedModelSelection({
      userDataPath,
      credentialStore: credentials.store,
      writeProviders() {
        throw new Error('metadata_write_failed');
      },
    });

    assert.throws(
      () => selection?.persistOAuthTokens({ access: 'new-access' }),
      /metadata_write_failed/,
    );
    assert.deepEqual(credentials.oauthTokens.get('oauth-group'), oldTokens);
    assert.equal(readFileSync(configFile, 'utf8').includes('new-access'), false);
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('explicit OAuth metadata updates preserve a legacy providers envelope and unknown root fields', () => {
  const userDataPath=mkdtempSync(path.join(os.tmpdir(),'peer-shared-envelope-'));
  try {
    const configFile=getSharedModelConfigPath(userDataPath);
    writeFileSync(configFile,JSON.stringify({future:{keep:['yes']},providers:[{id:'oauth',groupId:'account',provider:'openai',authMethod:'oauth_chatgpt',model:'gpt-5.5',enabled:true,isDefault:true,oauthConfigured:true,futureModel:'kept'}]}));
    const credentials=createCredentialStore({oauthTokens:{account:{access:'old'}}});
    const selection=loadSharedModelSelection({userDataPath,credentialStore:credentials.store});
    assert.ok(selection);selection.persistOAuthTokens({access:'new',expires:456});
    const saved=JSON.parse(readFileSync(configFile,'utf8'));
    assert.deepEqual(saved.future,{keep:['yes']});assert.equal(saved.providers[0].futureModel,'kept');
    assert.equal(saved.providers[0].oauthExpires,456);assert.equal(saved.providers[0].oauthTokens,undefined);
    assert.equal(credentials.oauthTokens.get('account')?.access,'new');
  } finally {rmSync(userDataPath,{recursive:true,force:true});}
});

test('legacy encrypted fields are not treated as usable TUI credentials', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-legacy-'));
  try {
    const configFile = getSharedModelConfigPath(userDataPath);
    writeFileSync(configFile, JSON.stringify([{
      id: 'legacy-1',
      model: 'legacy-model',
      enabled: true,
      isDefault: true,
      authMethod: 'api_key',
      apiKey: { encrypted: true, data: 'electron-ciphertext' },
    }]));

    const metadata = loadSharedModelMetadata({ userDataPath });
    assert.equal(metadata?.credentialStored, false);
    assert.equal(
      loadSharedModelSelection({
        userDataPath,
        credentialStore: createCredentialStore().store,
      }),
      null,
    );
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('loadSharedModelMetadataList expands Desktop v2 channels/models config', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-v2-'));
  try {
    writeFileSync(getSharedModelConfigPath(userDataPath), JSON.stringify({
      version: 2,
      channels: [
        {
          id: 'channel-api',
          groupId: 'channel-api',
          name: 'Idealab',
          provider: 'openai',
          baseUrl: 'https://example.test/v1',
          authMethod: 'api_key',
          apiKeyConfigured: true,
        },
        {
          id: 'channel-oauth',
          groupId: 'channel-oauth',
          name: 'ChatGPT',
          provider: 'openai',
          baseUrl: 'https://chatgpt.example/v1',
          authMethod: 'oauth_chatgpt',
          oauthConfigured: true,
        },
        {
          id: 'channel-grok',
          groupId: 'channel-grok',
          name: 'Grok',
          provider: 'xai',
          baseUrl: 'https://grok.example',
          authMethod: 'oauth_grok',
          oauthConfigured: true,
        },
      ],
      models: [
        {
          id: 'model-api-1',
          groupId: 'channel-api',
          model: 'gpt-test',
          enabled: true,
          isDefault: false,
        },
        {
          id: 'model-oauth-1',
          groupId: 'channel-oauth',
          model: 'gpt-5',
          enabled: true,
          isDefault: false,
        },
        {
          id: 'model-grok-1',
          groupId: 'channel-grok',
          model: 'grok-4.5',
          enabled: true,
          isDefault: true,
          contextWindow: 500_000,
        },
        {
          id: 'model-missing-channel',
          groupId: 'missing',
          model: 'ignored',
          enabled: true,
        },
      ],
    }, null, 2));

    const list = loadSharedModelMetadataList({ userDataPath });
    assert.equal(list.length, 3);
    // Conversations may bind by the model entry id; the list must expose it.
    assert.deepEqual(
      list.map((item) => item.entryId),
      ['model-api-1', 'model-oauth-1', 'model-grok-1'],
    );
    assert.deepEqual(
      list.map((item) => ({
        credentialId: item.credentialId,
        model: item.model,
        authMethod: item.authMethod,
        displayName: item.displayName,
        contextWindow: item.contextWindow,
      })),
      [
        {
          credentialId: 'channel-api',
          model: 'gpt-test',
          authMethod: 'api_key',
          displayName: 'Idealab',
          contextWindow: undefined,
        },
        {
          credentialId: 'channel-oauth',
          model: 'gpt-5',
          authMethod: 'oauth_chatgpt',
          displayName: 'ChatGPT',
          contextWindow: undefined,
        },
        {
          credentialId: 'channel-grok',
          model: 'grok-4.5',
          authMethod: 'oauth_grok',
          displayName: 'Grok',
          contextWindow: 500_000,
        },
      ],
    );

    const metadata = loadSharedModelMetadata({ userDataPath });
    assert.equal(metadata?.credentialId, 'channel-grok');
    assert.equal(metadata?.model, 'grok-4.5');
    assert.equal(metadata?.authMethod, 'oauth_grok');
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('loadSharedModelSelection resolves API keys from Desktop v2 config', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-v2-'));
  const credentials = createCredentialStore({
    apiKeys: { 'channel-api': 'desktop-secret' },
  });
  try {
    writeFileSync(getSharedModelConfigPath(userDataPath), JSON.stringify({
      version: 2,
      channels: [{
        id: 'channel-api',
        groupId: 'channel-api',
        name: 'Idealab',
        provider: 'openai',
        baseUrl: 'https://example.test/v1',
        authMethod: 'api_key',
        apiKeyConfigured: true,
      }],
      models: [{
        id: 'model-api-1',
        groupId: 'channel-api',
        model: 'gpt-test',
        enabled: true,
        isDefault: true,
      }],
    }, null, 2));

    const selection = loadSharedModelSelection({
      userDataPath,
      credentialStore: credentials.store,
    });
    assert.equal(selection?.credentialId, 'channel-api');
    assert.equal(selection?.apiKey, 'desktop-secret');
    assert.equal(selection?.model, 'gpt-test');
    assert.equal(selection?.baseUrl, 'https://example.test/v1');
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});

test('persistOAuthTokens keeps the Desktop v2 layout and preserves retired records', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-v2-'));
  const retiredChannel = { id: 'old-cli', channelId: 'qoder', authMethod: 'qoder_local_auth' };
  const retiredModel = { id: 'retired', groupId: 'channel-oauth', model: 'legacy', authMethod: 'oauth_google' };
  const credentials = createCredentialStore({
    oauthTokens: {
      'channel-oauth': {
        access: 'old-access',
        refresh: 'old-refresh',
        expires: 1_700_000_000_000,
      },
    },
  });
  try {
    writeFileSync(getSharedModelConfigPath(userDataPath), JSON.stringify({
      version: 2,
      channels: [{
        id: 'channel-oauth',
        groupId: 'channel-oauth',
        name: 'ChatGPT',
        provider: 'openai',
        baseUrl: 'https://chatgpt.example/v1',
        authMethod: 'oauth_chatgpt',
        oauthConfigured: true,
        oauthExpires: 1_700_000_000_000,
      }, retiredChannel],
      models: [{
        id: 'model-oauth-1',
        groupId: 'channel-oauth',
        model: 'gpt-5',
        enabled: true,
        isDefault: true,
      }, retiredModel],
    }, null, 2));

    const selection = loadSharedModelSelection({
      userDataPath,
      credentialStore: credentials.store,
    });
    assert.ok(selection);
    selection.persistOAuthTokens({
      access: 'new-access',
      refresh: 'new-refresh',
      expires: 1_800_000_000_000,
      accountId: 'account-1',
    });

    const stored = JSON.parse(readFileSync(getSharedModelConfigPath(userDataPath), 'utf8')) as {
      version: number;
      channels: Array<{ id: string; oauthExpires?: number; oauthConfigured?: boolean; oauthAccountId?: string }>;
      models: Array<{ id: string; model: string }>;
    };
    assert.equal(stored.version, 2);
    assert.equal(stored.channels.length, 2);
    assert.equal(stored.models.length, 2);
    assert.equal(stored.channels[0]?.id, 'channel-oauth');
    assert.equal(stored.channels[0]?.oauthConfigured, true);
    assert.equal(stored.channels[0]?.oauthExpires, 1_800_000_000_000);
    assert.equal(stored.channels[0]?.oauthAccountId, 'account-1');
    assert.equal(stored.models[0]?.model, 'gpt-5');
    assert.deepEqual(stored.channels[1], retiredChannel);
    assert.deepEqual(stored.models[1], retiredModel);
    assert.equal(loadSharedModelSelection({ userDataPath, credentialStore: credentials.store })?.authMethod, 'oauth_chatgpt');
    assert.equal(credentials.oauthTokens.get('channel-oauth')?.access, 'new-access');
    assert.equal(JSON.stringify(stored).includes('new-access'), false);
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});


test('normalizeReasoningEffortLevels matches Desktop UI rules', () => {
  assert.deepEqual(normalizeReasoningEffortLevels(undefined), ['off', 'low', 'default', 'high']);
  assert.deepEqual(normalizeReasoningEffortLevels([]), ['off', 'low', 'default', 'high']);
  assert.deepEqual(
    normalizeReasoningEffortLevels(['high', 'off', 'xhigh', 'bogus', 'low']),
    ['off', 'low', 'high', 'xhigh', 'bogus'],
  );
  assert.deepEqual(
    normalizeReasoningEffortLevels(['medium', 'high', 'low']),
    ['low', 'medium', 'high'],
  );
  assert.deepEqual(normalizeReasoningEffortLevels(['max', 'high', 'low']), ['low', 'high', 'max']);
});

test('loadSharedModelMetadata projects Desktop reasoningEffortLevels', () => {
  const userDataPath = mkdtempSync(path.join(os.tmpdir(), 'peer-shared-effort-'));
  try {
    const configFile = getSharedModelConfigPath(userDataPath);
    writeFileSync(configFile, JSON.stringify({
      version: 2,
      channels: [{
        id: 'channel-1',
        groupId: 'channel-1',
        name: 'Fixture Model',
        provider: 'openai',
        baseUrl: 'https://example.test/v1',
        authMethod: 'api_key',
        apiKeyConfigured: true,
        reasoningDefaultEffort: 'off',
      }],
      models: [{
        id: 'model-1',
        groupId: 'channel-1',
        model: 'cmodel',
        modelLabel: 'Cantus',
        enabled: true,
        isDefault: true,
        supportsReasoning: true,
        reasoningEffortLevels: ['off', 'low', 'default', 'high', 'xhigh'],
        reasoningDefaultEffort: 'default',
      }],
    }));
    const credentials = createCredentialStore({
      apiKeys: { 'channel-1': 'secret' },
    });
    const metadata = loadSharedModelMetadata({
      userDataPath,
      credentialStore: credentials.store,
    });
    assert.equal(metadata?.model, 'cmodel');
    assert.equal(metadata?.modelLabel, 'Cantus');
    assert.deepEqual(
      metadata?.supportedReasoningEfforts,
      ['off', 'low', 'default', 'high', 'xhigh'],
    );
    assert.equal(metadata?.defaultReasoningEffort, 'default');
  } finally {
    rmSync(userDataPath, { recursive: true, force: true });
  }
});
