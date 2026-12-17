import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import fs, { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import { setTimeout as delay } from 'node:timers/promises';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { createConversationStore } from '@peer-agent/conversation-store';
import { createProjectRegistry } from './host-runtime/providers.mjs';
import { createGoalPlanStore, readModelConfigFile } from './host-runtime/storage.mjs';

import {
  modelApiKeyCredentialKey,
  modelOauthCredentialKey,
} from '@peer-agent/credential-helper';
import { createLlmConfigStore as createLlmConfigStoreImpl } from './llm-config-store.mjs';
import {
  DEFAULT_CACHE_TTL_MS,
  DEFAULT_MISS_REFRESH_COOLDOWN_MS,
  fetchModelsDevRegistry,
  resetModelsDevRegistryCacheForTests,
} from './provider-adapters/models-dev-registry.mjs';
import { createProviderAccessIpcRegistrations } from './ipc/register-provider-access-ipc.mjs';
import { createProviderAccessApplicationService } from './provider-access-application-service.mjs';
import { registerDesktopProjectAgent } from './project-agent/project-agent-host.mjs';

const credentialStores = new Map();

function createMemoryCredentialClient(secrets) {
  return {
    getSecret(key) {
      return secrets.has(key) ? secrets.get(key) : null;
    },
    setSecret(key, value) {
      secrets.set(key, String(value));
    },
    deleteSecret(key) {
      return secrets.delete(key);
    },
  };
}

function createLlmConfigStore(options = {}) {
  const configFile = options.configFile;
  let secrets = credentialStores.get(configFile);
  if (!secrets) {
    secrets = new Map();
    credentialStores.set(configFile, secrets);
  }
  return createLlmConfigStoreImpl({
    credentialDataHome: path.dirname(configFile),
    ...options,
    credentialClient: options.credentialClient || createMemoryCredentialClient(secrets),
  });
}

function readPersistedModels(configFile) {
  const persisted = JSON.parse(readFileSync(configFile, 'utf8'));
  if (Array.isArray(persisted)) return persisted;
  const channels = new Map(persisted.channels.map((channel) => [channel.id || channel.groupId, channel]));
  return persisted.models.map((model) => ({
    ...channels.get(model.groupId),
    ...model,
  }));
}

function readPersistedChannels(configFile) {
  const persisted = JSON.parse(readFileSync(configFile, 'utf8'));
  if (Array.isArray(persisted)) {
    return [...new Map(persisted.map((model) => [model.groupId || model.id, model])).values()];
  }
  return persisted.channels;
}

function withStore(fn) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'llm-config-store-'));
  const configFile = path.join(dir, 'llm-providers.json');
  const credentialSecrets = new Map();
  credentialStores.set(configFile, credentialSecrets);
  const cleanup = () => {
    credentialStores.delete(configFile);
    rmSync(dir, { recursive: true, force: true });
  };
  let cleanupNow = true;
  try {
    const result = fn({ dir, configFile, credentialSecrets });
    if (result && typeof result.then === 'function') {
      cleanupNow = false;
      return result.finally(cleanup);
    }
    return result;
  } finally {
    if (cleanupNow) cleanup();
  }
}

function holdFixtureLock(configFile) {
  const lock = `${configFile}.lock`;
  mkdirSync(lock);
  const ownerFile = path.join(lock, 'owner.json');
  const owner = JSON.stringify({
    version: 1, pid: process.pid, host: os.hostname(), createdAtMs: Date.now(), nonce: randomUUID(),
  });
  writeFileSync(ownerFile, owner);
  return { ownerFile, owner };
}

const legacyChannels = [
  ['DeepSeek chat wire', 'deepseek', { wireOverride: 'openai-chat' }, { wireOverride: undefined }],
  ['DeepSeek responses wire', 'deepseek', { wireOverride: 'openai-responses' }, { wireOverride: undefined }],
  ['OAuth client fields', 'openai', { oauthClientId: 'old', oauthClientSecret: 'old', oauthClientSecretConfigured: true },
    { oauthClientId: undefined, oauthClientSecret: undefined, oauthClientSecretConfigured: undefined }],
  ['invalid custom headers', 'openai', { customHeaders: { 'content-type': 'application/json' } },
    { customHeaders: { 'content-type': 'application/json' }, customHeadersInvalid: true }],
  ['subscription channel model metadata', 'openai', { cacheWritePrice: 2, reasoningEffortLevels: ['low', 'medium'] },
    { cacheWritePrice: undefined, reasoningEffortLevels: undefined }, 'oauth_chatgpt'],
];

function writeLegacyChannelFixture(configFile, [name, channelId, fields, , authMethod = 'api_key']) {
  const store = createLlmConfigStore({ configFile });
  const first = store.addProvider({ channelId, authMethod, name, model: authMethod === 'oauth_chatgpt' ? 'gpt-5.3-codex-spark' : 'first' });
  if (authMethod === 'api_key') store.addModel(first.groupId, { model: 'second' });
  // Keep an unrelated valid override and unknown channel properties in the same file.
  const other = store.addProvider({ channelId: 'openai-compatible', baseUrl: 'https://fixture.invalid/v1', wireOverride: 'openai-responses', model: 'other' });
  const doc = readModelConfigFile(configFile).value;
  Object.assign(doc.channels.find(row => row.id === first.groupId), { future: { keep: true }, ...fields });
  writeFileSync(configFile, JSON.stringify(doc));
  return { store, first, other };
}

for (const fixture of legacyChannels) {
  test(`${fixture[0]} migrates once and later reads perform no writes or lock acquisition`, t => withStore(({ configFile }) => {
    const { store, first, other } = writeLegacyChannelFixture(configFile, fixture);
    const mkdir = mkdirSync;
    const rename = renameSync;
    let acquisitions = 0;
    let replacements = 0;
    const mkdirSpy = t.mock.method(fs, 'mkdirSync', (target, ...options) => {
      // The lock path resolves directory aliases (e.g. /var → /private/var).
      if (path.basename(target) === 'llm-providers.json.lock') acquisitions++;
      return mkdir(target, ...options);
    });
    const renameSpy = t.mock.method(fs, 'renameSync', (from, to) => {
      if (to === configFile) replacements++;
      return rename(from, to);
    });
    syncBuiltinESMExports();
    try {
      const items = store.listProviders();
      assert.ok(items.some(row => row.id === first.id));
      if (fixture[0] === 'invalid custom headers') {
        assert.equal(items.find(row => row.id === first.id).customHeadersInvalid, true);
      }
      const saved = readModelConfigFile(configFile);
      const inode = statSync(configFile, { bigint: true }).ino;
      const savedChannel = saved.value.channels.find(row => row.id === first.groupId);
      assert.deepEqual(savedChannel.future, { keep: true });
      for (const [field, value] of Object.entries(fixture[3])) {
        assert.deepEqual(savedChannel[field], value, field);
      }
      assert.equal(saved.value.channels.find(row => row.id === other.groupId).wireOverride, 'openai-responses');
      assert.equal(acquisitions, 1);
      assert.equal(replacements, 1);
      for (let i = 0; i < 3; i++) {
        assert.deepEqual(store.listProviders().map(row => row.model), items.map(row => row.model));
        assert.deepEqual(readModelConfigFile(configFile), saved);
        assert.equal(statSync(configFile, { bigint: true }).ino, inode);
      }
      assert.equal(acquisitions, 1);
      assert.equal(replacements, 1);
    } finally {
      mkdirSpy.mock.restore();
      renameSpy.mock.restore();
      syncBuiltinESMExports();
    }
  }));
}

test('an obsolete DeepSeek model override cannot erase the valid override on its channel', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const first = store.addProvider({ channelId: 'deepseek', model: 'first', wireOverride: 'anthropic-messages' });
  const last = store.addModel(first.groupId, { model: 'last' });
  const doc = readModelConfigFile(configFile).value;
  doc.models.find(row => row.id === last.id).wireOverride = 'openai-responses';
  writeFileSync(configFile, JSON.stringify(doc));
  assert.equal(store.listProviders().length, 2);
  const saved = readModelConfigFile(configFile);
  assert.equal(saved.value.channels[0].wireOverride, 'anthropic-messages');
  assert.equal(saved.value.models.find(row => row.id === last.id).wireOverride, undefined);
  assert.ok(store.listProviders().every(model => model.resolvedWire === 'anthropic-messages'));
  assert.deepEqual(readModelConfigFile(configFile), saved);
}));

test('several stores normalize a busy v2 snapshot without waiting or touching credentials', t => withStore(async ({ configFile }) => {
  const { first } = writeLegacyChannelFixture(configFile, legacyChannels[0]);
  const { ownerFile, owner } = holdFixtureLock(configFile);
  const before = readModelConfigFile(configFile);
  const waits = t.mock.method(Atomics, 'wait', () => assert.fail('a busy model lookup must not wait'));
  t.mock.method(console, 'warn', () => {});
  const results = await Promise.all(Array.from({ length: 4 }, async () => (
    createLlmConfigStore({ configFile }).listProviders()
  )));
  assert.equal(waits.mock.callCount(), 0);
  for (const items of results) {
    const model = items.find(row => row.id === first.id);
    assert.equal(model.model, 'first');
    assert.equal(model.resolvedWire, 'anthropic-messages');
  }
  assert.deepEqual(readModelConfigFile(configFile), before);
  assert.equal(readFileSync(ownerFile, 'utf8'), owner);
}));

test('llm:models:list serves only saved models from the selected channel during contention', t => withStore(async ({ configFile }) => {
  const { store, first } = writeLegacyChannelFixture(configFile, legacyChannels[0]);
  const { ownerFile, owner } = holdFixtureLock(configFile);
  const before = readModelConfigFile(configFile);
  t.mock.method(console, 'warn', () => {});
  const unused = () => assert.fail('unexpected provider port');
  const providers = createProviderAccessApplicationService({
    fetchQuota: unused, listProviders: store.listProviders, addProvider: unused, updateProvider: unused,
    removeProvider: unused, getCredential: id => store.getCredential(id, { timeoutMs: 0 }),
    setOAuthTokens: unused, refreshOAuthTokens: unused,
    getApiKeyRequestConfig: id => store.getApiKeyRequestConfig(id, { timeoutMs: 0 }),
    fetchWithRecovery: unused, openExternal: unused, writeClipboard: unused, sendOAuthEvent: unused,
    recordBaseline: unused, operations: { listModelCatalogForChannel: unused },
  });
  const handlers = new Map();
  createProviderAccessIpcRegistrations({ providers })[0].register({ handle: (name, handler) => handlers.set(name, handler) });
  assert.deepEqual(await handlers.get('llm:models:list')({}, { id: first.id }), {
    success: true, source: 'local', models: [{ id: 'first', label: 'first' }, { id: 'second', label: 'second' }],
  });
  assert.deepEqual(readModelConfigFile(configFile), before);
  assert.equal(readFileSync(ownerFile, 'utf8'), owner);
}));

test('Desktop model watcher broadcasts each migration and later edit exactly once', async t => {
  for (const fixture of [legacyChannels[0], legacyChannels[2], legacyChannels[3]]) {
    await t.test(fixture[0], () => withStore(async ({ dir, configFile }) => {
      const { store, other } = writeLegacyChannelFixture(configFile, fixture);
      mkdirSync(path.join(dir, 'projects'));
      const registry = createProjectRegistry({ filePath: path.join(dir, 'projects', 'registry.json') });
      const { workspaceId } = registry.ensureForPath(dir);
      const reply = { ok: true, item: { workspaceId, profile: {} }, pathExists: true };
      const handlers = new Map();
      let dispose;
      let pending;
      let notifications = 0;
      let reloads = 0;
      let latest;
      const readDetail = () => handlers.get('project-agent:get')({}, { workspaceId });
      const registrations = registerDesktopProjectAgent({
        dataHome: dir,
        enabled: () => true,
        getSettings: () => ({}),
        holdsLease: () => false,
        conversationStore: createConversationStore({ storeDir: path.join(dir, 'conversations') }),
        goalPlanStore: createGoalPlanStore({ storeDir: path.join(dir, 'goal-plans') }),
        classicCoreBridge: {
          isAvailable: () => true,
          isProjectBotHostActive: () => true,
          projectBotGet: async () => reply,
          readProjectBotAgentStatus: () => null,
        },
        listModels: store.listProviders,
        broadcast(channel, event) {
          if (channel !== 'project-agent:changed' || !event.memoryPolicyChanged || !event.workspaceIds.includes(workspaceId)) return;
          notifications++;
          clearTimeout(pending);
          pending = setTimeout(() => { reloads++; latest = readDetail(); }, 80);
        },
        onReady: host => { dispose = host.dispose; },
      });
      for (const registration of registrations) registration.register({ handle: (name, handler) => handlers.set(name, handler) });
      async function expectRefresh(count) {
        for (let i = 0; i < 100 && reloads < count; i++) await delay(20);
        assert.equal(reloads, count);
        const detail = await latest;
        await delay(250);
        assert.equal(notifications, count);
        assert.equal(reloads, count);
        return detail;
      }
      try {
        const old = readModelConfigFile(configFile);
        assert.equal((await readDetail()).ok, true);
        const migrated = readModelConfigFile(configFile);
        assert.notEqual(migrated.revision, old.revision);
        assert.equal(notifications, 1, 'the read fence publishes migration before a delayed watcher');
        assert.equal((await expectRefresh(1)).ok, true);
        assert.equal(readModelConfigFile(configFile).revision, migrated.revision);

        store.updateProvider(other.id, { model: 'updated-other' });
        const detail = await expectRefresh(2);
        assert.ok(detail.modelOptions.some(model => model.model === 'updated-other'));
      } finally {
        clearTimeout(pending);
        await latest;
        dispose();
      }
    }));
  }
});

test('bootstrap model lists read a v2 snapshot while a live owner blocks writes', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const saved = store.addProvider({ provider: 'openai', model: 'startup-fixture' });
  const { ownerFile, owner } = holdFixtureLock(configFile);
  const before = readFileSync(configFile, 'utf8');

  assert.deepEqual(store.listProviders().map(row => row.id), [saved.id]);
  assert.deepEqual(store.listGroups().map(row => row.model), ['startup-fixture']);
  assert.deepEqual(store.listChatProviders().map(row => row.id), [saved.id]);
  assert.throws(() => store.addProvider({ provider: 'openai', model: 'blocked' }), /model_config_lock_busy/);
  assert.equal(readFileSync(configFile, 'utf8'), before);
  assert.equal(readFileSync(ownerFile, 'utf8'), owner);
}));

test('bootstrap serves a normalized legacy snapshot when migration cannot take the write lock', t => withStore(({ configFile, credentialSecrets }) => {
  const raw = JSON.stringify([{ id: 'legacy', provider: 'openai', model: 'legacy-model', apiKey: 'synthetic-secret' }]);
  writeFileSync(configFile, raw);
  const { ownerFile, owner } = holdFixtureLock(configFile);
  const warn = t.mock.method(console, 'warn', () => {});
  const store = createLlmConfigStore({ configFile, legacySecretDecryptor: () => assert.fail('busy reader reached the Vault migration') });
  const [provider] = store.listProviders();
  assert.equal(provider.model, 'legacy-model');
  assert.equal(provider.groupId, 'legacy');
  assert.equal(Object.hasOwn(provider, 'apiKey'), false);
  assert.deepEqual(store.listGroups().map(row => row.id), ['legacy']);
  assert.equal(warn.mock.callCount(), 1);
  assert.match(warn.mock.calls[0].arguments[0], /migration deferred.*write lock is busy/);
  assert.equal(credentialSecrets.size, 0);
  assert.equal(readFileSync(configFile, 'utf8'), raw);
  assert.equal(readFileSync(ownerFile, 'utf8'), owner);
}));

test('configuration mutations preserve corrupt and future-version documents instead of replacing them with an empty store', () => withStore(({ configFile }) => {
  for (const original of ['{broken', JSON.stringify({ version: 99, channels: [], models: [], future: true })]) {
    writeFileSync(configFile, original);
    const store = createLlmConfigStore({ configFile });
    assert.throws(() => store.addProvider({ provider: 'openai', model: 'fixture' }), /model_config_/);
    assert.equal(readFileSync(configFile, 'utf8'), original);
  }
}));

test('a normal configuration mutation retains unknown root fields', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify({ version: 2, channels: [], models: [], future: { preserved: [1, 'yes'] } }));
  createLlmConfigStore({ configFile }).addProvider({ provider: 'openai', model: 'fixture' });
  assert.deepEqual(JSON.parse(readFileSync(configFile, 'utf8')).future, { preserved: [1, 'yes'] });
}));

test('retired model config is hidden, rejected and preserved alongside an API key channel', () => withStore(async ({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const openai = store.addProvider({ provider: 'openai', model: 'fixture', apiKey: 'synthetic-key' });
  const state = JSON.parse(readFileSync(configFile, 'utf8'));
  const local = { id: 'old-local', channelId: 'qoder', authMethod: 'qoder_local_auth' };
  const subscription = { id: 'old-subscription', channelId: 'google-ai', authMethod: 'oauth_google' };
  const legacyModels = [
    { id: 'stale-local', groupId: local.id, model: 'legacy-local', enabled: true, isDefault: true },
    { id: 'stale-subscription', groupId: subscription.id, model: 'legacy-subscription', enabled: true },
  ];
  state.channels.push(local, subscription);
  state.models.push(...legacyModels);
  const original = JSON.stringify(state);
  writeFileSync(configFile, original);

  assert.deepEqual(store.listProviders().map(model => model.id), [openai.id]);
  assert.deepEqual(store.listGroups().map(model => model.id), [openai.id]);
  assert.equal(store.getDecryptedApiKey(openai.id), 'synthetic-key');
  assert.equal(store.getCredential('stale-subscription'), null);
  assert.equal(store.getDecryptedApiKey('stale-local'), null);
  assert.equal((await store.testConnection('stale-local')).error, 'unsupported_provider');
  assert.equal((await store.testConnection('stale-subscription')).error, 'unsupported_auth_method');
  assert.throws(() => store.addProvider({ channelId: 'google-ai', authMethod: 'oauth_google' }), { code: 'unsupported_auth_method' });
  assert.throws(() => store.updateProvider('stale-local', { name: 'rename' }), { code: 'unsupported_provider' });
  assert.throws(() => store.removeGroup(subscription.id), { code: 'unsupported_auth_method' });
  assert.equal(readFileSync(configFile, 'utf8'), original);

  store.updateProvider(openai.id, { name: 'Current channel' });
  const updated = JSON.parse(readFileSync(configFile, 'utf8'));
  assert.deepEqual(updated.channels.filter(channel => channel.id !== openai.groupId), [local, subscription]);
  assert.deepEqual(updated.models.filter(model => model.id !== openai.id), legacyModels);
}));

test('flat history does not hide a supported Gemini API key in the same group', () => withStore(({ configFile }) => {
  const old = { id: 'old', groupId: 'shared', provider: 'gemini', channelId: 'google-ai', model: 'retired',
    authMethod: 'oauth_google', enabled: true, oauthTokens: { access: 'unused' } };
  const active = { id: 'current', groupId: 'shared', provider: 'gemini', channelId: 'google-ai', model: 'gemini-2.5-flash',
    authMethod: 'api_key', enabled: true, isDefault: true };
  writeFileSync(configFile, JSON.stringify([active, old]));
  const store = createLlmConfigStore({ configFile, legacySecretDecryptor() { assert.fail('accessed a retired credential'); } });
  assert.deepEqual(store.listProviders().map(model => [model.id, model.authMethod]), [['current', 'api_key']]);
  assert.deepEqual(JSON.parse(readFileSync(configFile, 'utf8')).models.find(model => model.id === old.id), old);
}));

test('a late connection diagnostic cannot overwrite a changed configuration or hold the writer lock during HTTP', () => withStore(async ({ configFile }) => {
  let release, started;
  const ready = new Promise(resolve => { started = resolve; });
  const response = new Promise(resolve => { release = resolve; });
  const store = createLlmConfigStore({ configFile, providerFetch: async () => { started(); return response; } });
  const item = store.addProvider({ provider: 'openai', model: 'fixture', apiKey: 'synthetic-key' });
  const checking = store.testConnection(item.id);
  await ready;
  const other = createLlmConfigStore({ configFile });
  other.updateProvider(item.id, { name: 'new configuration' });
  const before = readFileSync(configFile, 'utf8');
  release(new Response(JSON.stringify({ model: 'fixture' }), {status: 200, headers: {'content-type':'application/json'}}));
  assert.equal((await checking).success, true);
  assert.equal(readFileSync(configFile, 'utf8'), before);
}));

test('directory sync failure after config rename preserves actually committed OAuth credentials for reconciliation', () => withStore(async ({configFile, credentialSecrets}) => {
  const fs = (await import('node:fs')).default;
  const {syncBuiltinESMExports} = await import('node:module');
  const store=createLlmConfigStore({configFile});
  const provider=store.addProvider({provider:'openai',authMethod:'oauth_chatgpt'});
  const groupId=readPersistedChannels(configFile)[0].id;
  const original=fs.fsyncSync;let syncs=0;
  fs.fsyncSync=fd=>{
    // readAll can first persist a legitimate subscription metadata migration.
    // Inject only after this operation has actually written the new credential.
    if(credentialSecrets.has(modelOauthCredentialKey(groupId)) && ++syncs===2)throw new Error('fixture directory sync failure');
    return original(fd);
  };
  syncBuiltinESMExports();
  try {
    assert.throws(()=>store.setOAuthTokens(provider.id,{access:'synthetic-fresh',refresh:'synthetic-next',expires:Date.now()+3600000,accountId:'fixture'}),/model_config_commit_unknown/);
  } finally {fs.fsyncSync=original;syncBuiltinESMExports();}
  assert.equal(JSON.parse(credentialSecrets.get(modelOauthCredentialKey(groupId))).access,'synthetic-fresh');
  assert.equal(readPersistedChannels(configFile)[0].oauthConfigured,true);
  assert.equal(store.listProviders().find(p=>p.id===provider.id).oauthStatus.status,'connected');
}));

test('subscription provider creation defaults to GPT-6.2 Astra metadata', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({ provider: 'openai', authMethod: 'oauth_chatgpt' });

  assert.equal(provider.model, 'gpt-6.2-astra');
  assert.equal(provider.contextWindow, 400_000);
  assert.equal(provider.maxOutputTokens, 128_000);
  assert.equal(provider.inputPrice, 8);
  assert.equal(provider.cacheReadPrice, 0.4);
  assert.equal(provider.outputPrice, 40);
  assert.equal(provider.cacheWritePrice, undefined);
  assert.equal(provider.longContextInputThreshold, 272_000);
  assert.equal(provider.longContextInputPrice, 16);
  assert.equal(provider.longContextCacheReadPrice, 0.8);
  assert.equal(provider.longContextOutputPrice, 60);
  assert.equal(provider.supportsPromptCaching, true);
  assert.equal(provider.supportsReasoning, true);
  assert.deepEqual(provider.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
}));

test('subscription migration self-heals label/model mismatched records from builtin catalog sync', () => withStore(({ configFile }) => {
  // 复刻用户本机脏数据：builtin 目录同步只写了 GPT-6 Astra 的 label，model 仍是已下线的 gpt-5.5。
  const dirty = {
    id: 'da0a9685-882d-40b8-a0b4-8f6d4e3ac5a6',
    groupId: 'da0a9685-882d-40b8-a0b4-8f6d4e3ac5a6',
    provider: 'openai',
    channelId: 'openai',
    authMethod: 'oauth_chatgpt',
    model: 'gpt-5.5',
    modelLabel: 'GPT-6 Astra',
    metadataSource: 'builtin',
    metadataSyncedAt: '2026-09-05T06:32:57.847Z',
  };
  writeFileSync(configFile, JSON.stringify({ models: [dirty], channels: [] }));

  const restored = createLlmConfigStore({ configFile }).listProviders();
  const healed = restored.find((item) => item.id === dirty.id);

  assert.ok(healed, 'provider should be restored');
  assert.equal(healed.model, 'gpt-6-astra');
  assert.equal(healed.modelLabel, 'GPT-6 Astra');

  const persisted = readPersistedModels(configFile).find((item) => item.id === dirty.id);
  assert.equal(persisted.model, 'gpt-6-astra');
}));

test('subscription migration preserves configured IDs when mismatched label has no unique catalog match', () => withStore(({ configFile }) => {
  const dirty = {
    id: '32ddcdf4-9cbd-4ca6-87b1-f3d596cc25d9',
    groupId: '32ddcdf4-9cbd-4ca6-87b1-f3d596cc25d9',
    provider: 'openai',
    channelId: 'openai',
    authMethod: 'oauth_chatgpt',
    model: 'gpt-5.5',
    modelLabel: 'GPT-5.5',
    metadataSource: 'builtin',
  };
  writeFileSync(configFile, JSON.stringify({ models: [dirty], channels: [] }));

  const restored = createLlmConfigStore({ configFile }).listProviders();
  const healed = restored.find((item) => item.id === dirty.id);

  assert.ok(healed, 'provider should be restored');
  assert.equal(healed.model, dirty.model);
  assert.equal(healed.modelLabel, dirty.modelLabel);
}));

test('subscription context tiers project through creation, update, and reload', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const compact = store.addProvider({
    provider: 'openai',
    authMethod: 'oauth_chatgpt',
    modelOptionValues: { contextTier: 400_000 },
  });
  const extended = store.addProvider({
    provider: 'openai',
    authMethod: 'oauth_chatgpt',
    model: 'gpt-5.6-sol',
    modelOptionValues: { contextTier: 1_000_000 },
  });

  assert.equal(compact.contextWindow, 400_000);
  assert.equal(extended.contextWindow, 1_000_000);

  const initiallyRestored = createLlmConfigStore({ configFile }).listProviders();
  assert.equal(initiallyRestored.find((item) => item.id === compact.id)?.contextWindow, 400_000);
  assert.equal(initiallyRestored.find((item) => item.id === extended.id)?.contextWindow, 1_000_000);

  const switched = store.updateProvider(compact.id, {
    modelOptionValues: { contextTier: 1_000_000 },
  });
  assert.equal(switched.contextWindow, 1_000_000);

  const restoredAfterSwitch = createLlmConfigStore({ configFile }).listProviders();
  assert.equal(restoredAfterSwitch.find((item) => item.id === compact.id)?.contextWindow, 1_000_000);
  assert.deepEqual(
    restoredAfterSwitch.find((item) => item.id === compact.id)?.modelOptionValues,
    { contextTier: 1_000_000 },
  );
}));

test('GPT-6.2 Astra and Sol selections survive reload and retain their own metadata', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const astra = store.addProvider({ provider: 'openai', authMethod: 'oauth_chatgpt', model: 'gpt-6.2-astra' });
  const sol = store.addModel(astra.groupId, { model: 'gpt-6.2-sol' });
  store.updateProvider(astra.id, { modelOptionValues: { contextTier: 1_000_000 } });
  store.updateProvider(sol.id, { modelOptionValues: { contextTier: 1_000_000 } });

  const reloaded = createLlmConfigStore({ configFile }).listProviders();
  const restoredAstra = reloaded.find((row) => row.id === astra.id);
  const restoredSol = reloaded.find((row) => row.id === sol.id);

  assert.equal(restoredAstra.model, 'gpt-6.2-astra');
  assert.equal(restoredAstra.modelLabel, 'GPT-6.2 Astra');
  assert.equal(restoredAstra.contextWindow, 1_000_000);
  assert.equal(restoredAstra.maxOutputTokens, 128_000);
  assert.equal(restoredAstra.inputPrice, 8);
  assert.equal(restoredAstra.cacheReadPrice, 0.4);
  assert.equal(restoredAstra.outputPrice, 40);
  assert.equal(restoredAstra.longContextInputThreshold, 272_000);
  assert.equal(restoredAstra.longContextInputPrice, 16);
  assert.equal(restoredAstra.longContextCacheReadPrice, 0.8);
  assert.equal(restoredAstra.longContextOutputPrice, 60);
  assert.deepEqual(restoredAstra.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);

  assert.equal(restoredSol.model, 'gpt-6.2-sol');
  assert.equal(restoredSol.modelLabel, 'GPT-6.2 Sol');
  assert.equal(restoredSol.contextWindow, 1_000_000);
  assert.equal(restoredSol.maxOutputTokens, 128_000);
  assert.equal(restoredSol.inputPrice, 2);
  assert.equal(restoredSol.cacheReadPrice, 0.1);
  assert.equal(restoredSol.outputPrice, 10);
  assert.equal(restoredSol.longContextInputThreshold, 272_000);
  assert.equal(restoredSol.longContextInputPrice, 4);
  assert.equal(restoredSol.longContextCacheReadPrice, 0.2);
  assert.equal(restoredSol.longContextOutputPrice, 15);
  assert.deepEqual(restoredSol.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
}));

test('GPT-6 Astra subscription metadata persists across config reload', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const created = store.addProvider({
    provider: 'openai',
    authMethod: 'oauth_chatgpt',
    model: 'gpt-6-astra',
    modelLabel: 'GPT-6 Astra',
    metadataSource: 'builtin',
  });

  const reloaded = createLlmConfigStore({ configFile });
  const provider = reloaded.listProviders().find((item) => item.id === created.id);
  assert.ok(provider);
  assert.equal(provider.model, 'gpt-6-astra');
  assert.equal(provider.modelLabel, 'GPT-6 Astra');
  assert.equal(provider.contextWindow, 400_000);
  assert.equal(provider.maxOutputTokens, 128_000);
  assert.equal(provider.inputPrice, 10);
  assert.equal(provider.cacheReadPrice, 1);
  assert.equal(provider.outputPrice, 50);
  assert.equal(provider.supportsVision, true);
  assert.equal(provider.supportsReasoning, true);
  assert.equal(provider.supportsPromptCaching, true);
  assert.deepEqual(provider.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
}));

test('GPT-6.1 Sol subscription selection and context survive updates and reload', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const selected = store.addProvider({ provider: 'openai', authMethod: 'oauth_chatgpt', model: 'gpt-6.1-sol' });
  assert.equal(selected.model, 'gpt-6.1-sol');
  assert.equal(selected.contextWindow, 400_000);
  store.updateProvider(selected.id, { modelOptionValues: { contextTier: 1_000_000 } });
  const restored = createLlmConfigStore({ configFile }).listProviders().find(row => row.id === selected.id);
  assert.equal(restored.model, 'gpt-6.1-sol');
  assert.equal(restored.contextWindow, 1_000_000);
  assert.equal(restored.maxOutputTokens, 128_000);
  assert.deepEqual(restored.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
  assert.equal(restored.cacheReadPrice, 0.1);
  assert.equal(restored.longContextInputThreshold, 272_000);
  assert.equal(restored.longContextInputPrice, 4);
  assert.equal(restored.longContextCacheReadPrice, 0.2);
  assert.equal(restored.longContextOutputPrice, 15);
}));

test('GPT-6.1 Terra selection survives reload and retains its own metadata', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const selected = store.addProvider({ provider: 'openai', authMethod: 'oauth_chatgpt', model: 'gpt-6.1-terra' });
  assert.equal(selected.model, 'gpt-6.1-terra');
  store.updateProvider(selected.id, { modelOptionValues: { contextTier: 1_000_000 } });
  const restored = createLlmConfigStore({ configFile }).listProviders().find(row => row.id === selected.id);
  assert.equal(restored.model, 'gpt-6.1-terra');
  assert.equal(restored.modelLabel, 'GPT-6.1 Terra');
  assert.equal(restored.contextWindow, 1_000_000);
  assert.equal(restored.maxOutputTokens, 128_000);
  assert.deepEqual(restored.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh', 'max']);
  assert.equal(restored.inputPrice, 1);
  assert.equal(restored.outputPrice, 5);
  assert.equal(restored.cacheReadPrice, 0.05);
  assert.equal(restored.longContextInputPrice, 2);
  assert.equal(restored.longContextCacheReadPrice, 0.1);
  assert.equal(restored.longContextOutputPrice, 7.5);
}));

test('GPT-5.6 subscription model persists prompt cache and reasoning effort metadata', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'oauth_chatgpt',
    model: 'gpt-5.6-sol',
  });

  assert.equal(provider.cacheReadPrice, 0.5);
  assert.equal(provider.supportsPromptCaching, true);
  assert.deepEqual(provider.reasoningEffortLevels, ['low', 'default', 'high', 'xhigh', 'max']);

  const reloaded = createLlmConfigStore({ configFile }).listProviders()
    .find((item) => item.id === provider.id);
  assert.equal(reloaded?.supportsPromptCaching, true);
  assert.deepEqual(reloaded?.reasoningEffortLevels, ['low', 'default', 'high', 'xhigh', 'max']);
}));

test('subscription provider supports multiple configured models in one group', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const first = store.addProvider({ provider: 'openai', authMethod: 'oauth_chatgpt' });
  const second = store.addModel(first.groupId, {
    model: 'gpt-5.4',
    modelLabel: 'GPT-5.4',
    metadataSource: 'remote',
  });

  assert.equal(second.groupId, first.groupId);
  assert.equal(second.authMethod, 'oauth_chatgpt');
  assert.equal(second.model, 'gpt-5.4');
  assert.equal(second.modelLabel, 'GPT-5.4');
  assert.deepEqual(
    store.listProviders().map((provider) => provider.model),
    ['gpt-6.2-astra', 'gpt-5.4'],
  );
}));

test('chat provider compatibility list returns configured records without catalog expansion', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const first = store.addProvider({ provider: 'openai', authMethod: 'oauth_chatgpt' });
  store.addModel(first.groupId, { model: 'gpt-5.4', modelLabel: 'GPT-5.4' });

  const configured = store.listProviders();
  const chat = store.listChatProviders();

  assert.deepEqual(chat.map((provider) => provider.id), configured.map((provider) => provider.id));
  assert.deepEqual(chat.map((provider) => provider.model), ['gpt-6.2-astra', 'gpt-5.4']);
  assert.equal(new Set(chat.map((provider) => provider.id)).size, chat.length);
}));

test('subscription provider migration backfills pricing and context metadata', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify([
    {
      id: 'p1',
      provider: 'openai',
      authMethod: 'oauth_chatgpt',
      name: 'ChatGPT 订阅',
      baseUrl: 'https://chatgpt.com/backend-api/codex',
      model: 'gpt-5.6-sol',
      apiKey: { encrypted: false, data: '' },
      oauthTokens: { encrypted: false, data: '' },
      enabled: true,
      isDefault: true,
      createdAt: '2026-01-01T00:00:00.000Z',
      contextWindow: 0,
      maxOutputTokens: 0,
      inputPrice: 0,
      outputPrice: 0,
      cacheWritePrice: 9,
      cacheReadPrice: 0,
      supportsReasoning: false,
      supportsPromptCaching: false,
    },
  ], null, 2));

  const store = createLlmConfigStore({ configFile });
  const [provider] = store.listProviders();
  assert.equal(provider.contextWindow, 400_000);
  assert.equal(provider.maxOutputTokens, 128_000);
  assert.equal(provider.inputPrice, 5);
  assert.equal(provider.cacheReadPrice, 0.5);
  assert.equal(provider.outputPrice, 30);
  assert.equal(provider.cacheWritePrice, undefined);
  assert.equal(provider.longContextOutputPrice, undefined);
  assert.equal(provider.supportsReasoning, true);
  assert.equal(provider.supportsPromptCaching, true);

  const persisted = readPersistedModels(configFile)[0];
  assert.equal(persisted.contextWindow, 400_000);
  assert.equal(persisted.maxOutputTokens, 128_000);
  assert.equal(persisted.inputPrice, 5);
  assert.equal(persisted.cacheWritePrice, undefined);
}));

test('subscription provider migration restores GPT-5.6 prompt cache and effort levels', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify([
    {
      id: 'sol',
      provider: 'openai',
      authMethod: 'oauth_chatgpt',
      name: 'ChatGPT 订阅',
      baseUrl: 'https://chatgpt.com/backend-api/codex',
      model: 'gpt-5.6-sol',
      enabled: true,
      isDefault: true,
      createdAt: '2026-01-01T00:00:00.000Z',
      contextWindow: 353_000,
      supportsReasoning: true,
      supportsPromptCaching: false,
    },
  ], null, 2));

  const store = createLlmConfigStore({ configFile });
  const [provider] = store.listProviders();
  assert.equal(provider.contextWindow, 400_000);
  assert.equal(provider.supportsPromptCaching, true);
  assert.deepEqual(provider.reasoningEffortLevels, ['low', 'default', 'high', 'xhigh', 'max']);

  const [persisted] = readPersistedModels(configFile);
  assert.equal(persisted.contextWindow, 400_000);
  assert.equal(persisted.supportsPromptCaching, true);
  assert.deepEqual(persisted.reasoningEffortLevels, ['low', 'default', 'high', 'xhigh', 'max']);
}));

test('Grok OAuth records migrate to the official display name', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify([
    {
      id: 'grok-oauth',
      provider: 'openai',
      authMethod: 'oauth_grok',
      name: 'Grok 订阅',
      baseUrl: 'https://cli-chat-proxy.grok.com/v1',
      model: 'grok-4.5',
      enabled: true,
      isDefault: true,
      createdAt: '2026-01-01T00:00:00.000Z',
    },
  ], null, 2));

  const store = createLlmConfigStore({ configFile });
  const [provider] = store.listProviders();
  assert.equal(provider.name, 'Grok 官方');
  assert.equal(provider.channelId, 'grok');
  assert.equal(provider.authMethod, 'oauth_grok');

  const [persisted] = readPersistedModels(configFile);
  assert.equal(persisted.name, 'Grok 官方');
}));

test('Grok official channel wins over stale low/medium/high effort cache', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify({
    version: 2,
    channels: [{
      id: 'grok-group',
      groupId: 'grok-group',
      provider: 'openai',
      channelId: 'grok',
      authMethod: 'oauth_grok',
      name: 'Grok 官方',
      baseUrl: 'https://cli-chat-proxy.grok.com/v1',
      oauthConfigured: true,
      createdAt: '2026-01-01T00:00:00.000Z',
    }],
    models: [{
      id: 'grok-46',
      groupId: 'grok-group',
      provider: 'openai',
      channelId: 'grok',
      authMethod: 'oauth_grok',
      name: 'Grok 官方',
      baseUrl: 'https://cli-chat-proxy.grok.com/v1',
      model: 'grok-4.6',
      enabled: true,
      isDefault: true,
      supportsReasoning: true,
      reasoningEffortLevels: ['low', 'medium', 'high'],
      reasoningDefaultEffort: 'high',
      createdAt: '2026-01-01T00:00:00.000Z',
    }],
  }, null, 2));

  const store = createLlmConfigStore({ configFile });
  const [provider] = store.listProviders();
  assert.deepEqual(provider.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh']);
  assert.equal(provider.reasoningDefaultEffort, 'high');
  assert.equal(provider.reasoningParamStyle, 'openai-effort');
  assert.equal(provider.reasoningEffortMap?.xhigh, 'xhigh');

  const [persisted] = readPersistedModels(configFile);
  assert.deepEqual(persisted.reasoningEffortLevels, ['low', 'medium', 'high', 'xhigh']);
}));


test('legacy provider entries migrate to channel fields without losing stored settings', () => withStore(({ configFile, credentialSecrets }) => {
  writeFileSync(configFile, JSON.stringify([
    {
      id: 'p1',
      provider: 'openai',
      authMethod: 'api_key',
      name: 'Custom gateway',
      baseUrl: 'https://gateway.example/v1',
      model: 'model-a',
      apiKey: { encrypted: false, data: 'secret-key' },
      oauthTokens: { encrypted: false, data: '' },
      enabled: false,
      isDefault: true,
      createdAt: '2026-01-01T00:00:00.000Z',
      contextWindow: 1234,
      maxOutputTokens: 5678,
      inputPrice: 1,
      outputPrice: 2,
      cacheReadPrice: 0.5,
      supportsVision: true,
      supportsReasoning: true,
      supportsPromptCaching: true,
    },
  ], null, 2));

  const store = createLlmConfigStore({ configFile });
  const [provider] = store.listProviders();

  assert.equal(provider.channelId, 'openai-compatible');
  assert.equal(provider.resolvedWire, 'openai-chat');
  assert.equal(provider.name, 'Custom gateway');
  assert.equal(provider.baseUrl, 'https://gateway.example/v1');
  assert.equal(provider.model, 'model-a');
  assert.equal(provider.enabled, false);
  assert.equal(provider.isDefault, true);
  assert.equal(provider.contextWindow, 1234);
  assert.equal(provider.maxOutputTokens, 5678);
  assert.equal(provider.inputPrice, 1);
  assert.equal(provider.outputPrice, 2);
  assert.equal(provider.cacheReadPrice, 0.5);
  assert.equal(provider.supportsVision, true);
  assert.equal(provider.supportsReasoning, true);
  assert.equal(provider.supportsPromptCaching, true);
  assert.equal(provider.apiKeyConfigured, true);

  const persisted = readPersistedModels(configFile)[0];
  assert.equal(persisted.channelId, 'openai-compatible');
  assert.equal(Object.hasOwn(persisted, 'apiKey'), false);
  assert.equal(Object.hasOwn(persisted, 'oauthTokens'), false);
  assert.equal(persisted.apiKeyConfigured, true);
  assert.equal(persisted.apiKeyMasked, 'secr...-key');
  assert.equal(credentialSecrets.get('model/p1/api-key'), 'secret-key');
  assert.equal(store.getDecryptedApiKey('p1'), 'secret-key');
}));

test('Kimi Coding Plan models migrate off/default effort levels to K3 multi-level effort', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify({
    version: 2,
    channels: [{
      id: 'kimi-group',
      groupId: 'kimi-group',
      provider: 'openai',
      channelId: 'kimi-coding-plan',
      authMethod: 'api_key',
      name: 'Kimi Coding Plan',
      baseUrl: 'https://api.kimi.com/coding/v1',
      apiKeyConfigured: true,
      createdAt: '2026-01-01T00:00:00.000Z',
    }],
    models: [{
      id: 'kimi-model',
      groupId: 'kimi-group',
      model: 'k3-256k',
      enabled: true,
      isDefault: true,
      supportsReasoning: true,
      reasoningEffortLevels: ['off', 'default'],
      reasoningDefaultEffort: 'default',
      reasoningParamStyle: 'none',
      metadataSource: 'manual',
    }],
  }, null, 2));

  const store = createLlmConfigStore({ configFile });
  const [provider] = store.listProviders();
  assert.equal(provider.channelId, 'kimi-coding-plan');
  assert.deepEqual(provider.reasoningEffortLevels, ['off', 'low', 'default', 'max']);
  assert.equal(provider.reasoningDefaultEffort, 'default');
  assert.equal(provider.reasoningParamStyle, 'openai-effort');
  assert.equal(provider.supportsReasoning, true);
  assert.equal(provider.reasoningEffortMap?.default, 'high');
  assert.equal(provider.reasoningEffortMap?.max, 'max');

  const [persisted] = readPersistedModels(configFile);
  assert.deepEqual(persisted.reasoningEffortLevels, ['off', 'low', 'default', 'max']);
  assert.equal(persisted.reasoningDefaultEffort, 'default');
  assert.equal(persisted.reasoningParamStyle, 'openai-effort');
}));

test('DeepSeek models migrate off/default effort levels to Anthropic low/high/max', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify({
    version: 2,
    channels: [{
      id: 'ds-group',
      groupId: 'ds-group',
      provider: 'openai',
      channelId: 'deepseek',
      authMethod: 'api_key',
      name: 'DeepSeek',
      baseUrl: 'https://api.deepseek.com',
      apiKeyConfigured: true,
      createdAt: '2026-01-01T00:00:00.000Z',
    }],
    models: [{
      id: 'ds-model',
      groupId: 'ds-group',
      model: 'deepseek-v4-flash',
      enabled: true,
      isDefault: true,
      supportsReasoning: true,
      reasoningEffortLevels: ['off', 'default'],
      reasoningDefaultEffort: 'default',
      metadataSource: 'manual',
    }],
  }, null, 2));

  const store = createLlmConfigStore({ configFile });
  const [provider] = store.listProviders();
  assert.equal(provider.channelId, 'deepseek');
  assert.equal(provider.provider, 'anthropic');
  assert.equal(provider.baseUrl, 'https://api.deepseek.com/anthropic');
  assert.equal(provider.resolvedWire, 'anthropic-messages');
  assert.deepEqual(provider.reasoningEffortLevels, ['off', 'low', 'high', 'max']);
  assert.equal(provider.reasoningDefaultEffort, 'high');
  assert.equal(provider.reasoningParamStyle, 'anthropic-enabled-output-effort');
  assert.equal(provider.supportsReasoning, true);

  const [persisted] = readPersistedModels(configFile);
  assert.equal(persisted.baseUrl, 'https://api.deepseek.com/anthropic');
  assert.deepEqual(persisted.reasoningEffortLevels, ['off', 'low', 'high', 'max']);
  assert.equal(persisted.reasoningDefaultEffort, 'high');
  assert.equal(persisted.reasoningParamStyle, 'anthropic-enabled-output-effort');
}));

test('supportsPromptCaching falls back to channel capability when the model record omits it', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify({
    version: 2,
    channels: [
      {
        id: 'ds-group',
        groupId: 'ds-group',
        provider: 'openai',
        channelId: 'deepseek',
        authMethod: 'api_key',
        name: 'DeepSeek',
        baseUrl: 'https://api.deepseek.com',
        apiKeyConfigured: true,
        createdAt: '2026-01-01T00:00:00.000Z',
      },
      {
        // Google AI 渠道明确声明 promptCache: false，模型条目缺失缓存字段时应保持 false。
        id: 'q-group',
        groupId: 'q-group',
        provider: 'openai',
        channelId: 'google-ai',
        authMethod: 'api_key',
        name: 'Google AI',
        baseUrl: 'https://generativelanguage.googleapis.com/v1beta',
        apiKeyConfigured: false,
        createdAt: '2026-01-01T00:00:00.000Z',
      },
    ],
    models: [
      // DeepSeek：渠道支持缓存，模型条目未声明 → 回填为 true。
      {
        id: 'ds-model',
        groupId: 'ds-group',
        model: 'deepseek-v4-flash',
        enabled: true,
        isDefault: true,
        metadataSource: 'models.dev',
        supportsPromptCaching: null,
      },
      // Google AI：渠道不支持缓存，模型条目未声明 → 保持 false。
      {
        id: 'q-model',
        groupId: 'q-group',
        model: 'gemini-2.5-flash',
        enabled: true,
        metadataSource: 'remote',
        supportsPromptCaching: null,
      },
    ],
  }, null, 2));

  const store = createLlmConfigStore({ configFile });
  const views = store.listProviders();
  const ds = views.find((p) => p.model === 'deepseek-v4-flash');
  const q = views.find((p) => p.model === 'gemini-2.5-flash');

  // 渠道支持缓存 → 模型条目缺失时回填为 true，使渲染层门控 (=== true) 命中。
  assert.equal(ds.supportsPromptCaching, true);

  // 渠道明确不支持缓存 → 模型条目缺失时保持 undefined（不误判为「禁用缓存」，
  // 也不回填 false，保持与无缓存渠道原有语义一致）。
  assert.equal(q.supportsPromptCaching, undefined);
}));

test('supportsPromptCaching stays undefined when the channel cannot be resolved', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify({
    version: 2,
    channels: [{
      id: 'opaque-group',
      groupId: 'opaque-group',
      provider: 'openai',
      // 自定义 baseUrl 且非已知渠道 → resolveChannel 掷错，视图应安全回退为 undefined。
      baseUrl: 'https://custom.example.test/v1',
      authMethod: 'api_key',
      apiKeyConfigured: true,
      name: 'Opaque',
      createdAt: '2026-01-01T00:00:00.000Z',
    }],
    models: [{
      id: 'opaque-model',
      groupId: 'opaque-group',
      model: 'custom-model',
      enabled: true,
      metadataSource: 'remote',
      supportsPromptCaching: null,
    }],
  }, null, 2));

  const store = createLlmConfigStore({ configFile });
  const [provider] = store.listProviders();
  assert.equal(provider.supportsPromptCaching, undefined);
}));

test('manual provider creation and updates persist max output tokens', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'secret-key',
    maxOutputTokens: 8192,
  });

  assert.equal(provider.maxOutputTokens, 8192);

  const updated = store.updateProvider(provider.id, { maxOutputTokens: 4096 });
  assert.equal(updated.maxOutputTokens, 4096);

  const persisted = readPersistedModels(configFile)[0];
  assert.equal(persisted.maxOutputTokens, 4096);
}));

test('manual provider creation and updates persist reasoning effort maps', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'secret-key',
    supportsReasoning: true,
    reasoningParamStyle: 'openai-effort',
    reasoningEffortMap: {
      minimal: 'high',
      low: 'high',
      medium: 'high',
      high: 'high',
      xhigh: 'max',
    },
  });

  assert.deepEqual(provider.reasoningEffortMap, {
    minimal: 'high',
    low: 'high',
    medium: 'high',
    high: 'high',
    xhigh: 'max',
  });

  const updated = store.updateProvider(provider.id, {
    reasoningEffortMap: { medium: 'high', xhigh: 'max' },
  });
  assert.deepEqual(updated.reasoningEffortMap, { medium: 'high', xhigh: 'max' });

  const persisted = readPersistedModels(configFile)[0];
  assert.deepEqual(persisted.reasoningEffortMap, { medium: 'high', xhigh: 'max' });
}));



test('API key connection test uses the shared Desktop provider transport', async () => withStore(async ({ configFile }) => {
  const calls = [];
  const store = createLlmConfigStore({
    configFile,
    providerFetch: async (url, init) => {
      calls.push({ url, init });
      return new Response(JSON.stringify({ model: 'gpt-test' }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    },
  });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'secret-key',
    baseUrl: 'https://api.openai.com/v1',
    model: 'gpt-test',
  });

  const result = await store.testConnection(provider.id);

  assert.equal(result.success, true);
  assert.equal(result.model, 'gpt-test');
  assert.equal(calls.length, 1);
  assert.equal(calls[0].url, 'https://api.openai.com/v1/chat/completions');
  assert.equal(JSON.parse(calls[0].init.body).model, 'gpt-test');
}));

test('connection test sends custom headers and redacts their values like the API key', async () => withStore(async ({ configFile }) => {
  const calls = [];
  const store = createLlmConfigStore({
    configFile,
    providerFetch: async (url, init) => {
      calls.push({ url, init });
      return new Response('tenant token tenant-secret-value-42 rejected for key rc-api-key-secret-1; tenant=default', { status: 403 });
    },
  });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'rc-api-key-secret-1',
    baseUrl: 'https://gateway.example/v1',
    model: 'gateway-model',
    customHeaders: { 'X-Tenant-Token': 'tenant-secret-value-42', 'X-Gateway-Project': 'default' },
  });

  const result = await store.testConnection(provider.id);

  assert.equal(result.success, false);
  assert.equal(calls[0].init.headers['X-Tenant-Token'], 'tenant-secret-value-42');
  assert.equal(calls[0].init.headers['X-Gateway-Project'], 'default');
  assert.equal(calls[0].init.headers.Authorization, 'Bearer rc-api-key-secret-1');
  // Header 值与 API Key 同样在源头脱敏；default 这类短取值保持可读。
  const redacted = 'HTTP 403: tenant token [redacted] rejected for key [redacted]; tenant=default';
  assert.equal(result.error, redacted);
  assert.equal(result.diagnostic.sanitizedDetail, redacted);
  const storedDiagnostic = store.listProviders().find((item) => item.id === provider.id).lastDiagnostic;
  assert.equal(JSON.stringify(storedDiagnostic).includes('tenant-secret-value-42'), false);
}));

test('connection test redacts a header value before truncating the error text', async () => withStore(async ({ configFile }) => {
  // 远端回显的正文在 200 字处被截断，截断点落在 Header 值内部。
  const secret = 'tenant-secret-value-42';
  const store = createLlmConfigStore({
    configFile,
    providerFetch: async () => new Response(`${'x'.repeat(180)}${secret}${'y'.repeat(40)}`, { status: 403 }),
  });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'rc-api-key-secret-1',
    baseUrl: 'https://gateway.example/v1',
    model: 'gateway-model',
    customHeaders: { 'X-Tenant-Token': secret },
  });

  const error = (await store.testConnection(provider.id)).error;

  assert.equal(error.length, 'HTTP 403: '.length + 200);
  assert.equal(error.includes('tenant-sec'), false);
  // 180 + 10（[redacted]）+ 10 = 200：先替换再截断，长度不变且不留下半截值。
  assert.equal(error, `HTTP 403: ${'x'.repeat(180)}[redacted]${'y'.repeat(10)}`);
}));

test('legacy provider updates also update channel identity when channelId is omitted', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'secret-key',
  });

  const updated = store.updateProvider(provider.id, {
    provider: 'anthropic',
    baseUrl: 'https://api.anthropic.com',
    model: 'claude-test',
  });

  assert.equal(updated.provider, 'anthropic');
  assert.equal(updated.channelId, 'anthropic');
  assert.equal(updated.resolvedWire, 'anthropic-messages');
}));

// ── B-2 多模型分组(groupId) ────────────────────────────────

test('addProvider without groupId makes each record its own group', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const p = store.addProvider({ provider: 'openai', authMethod: 'api_key', apiKey: 'k', model: 'model-a' });
  assert.equal(p.groupId, p.id, 'new provider self-groups (groupId === id)');
}));

test('legacy records migrate to self groups (groupId backfilled to id) and persist', () => withStore(({ configFile }) => {
  writeFileSync(configFile, JSON.stringify([
    {
      id: 'legacy-1',
      provider: 'anthropic',
      authMethod: 'api_key',
      name: 'Legacy',
      baseUrl: 'https://api.anthropic.com',
      model: 'claude-x',
      apiKey: { encrypted: false, data: 'sk-legacy' },
      enabled: true,
      isDefault: true,
      createdAt: '2026-01-01T00:00:00.000Z',
    },
  ], null, 2));

  const store = createLlmConfigStore({ configFile });
  const [view] = store.listProviders();
  assert.equal(view.groupId, 'legacy-1', 'legacy record self-groups by its id');

  const persisted = readPersistedModels(configFile)[0];
  assert.equal(persisted.groupId, 'legacy-1', 'groupId backfill is written to disk');
}));

test('addModel adds a second model to the same group sharing credentials without re-entering apiKey', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const base = store.addProvider({
    provider: 'anthropic',
    authMethod: 'api_key',
    apiKey: 'shared-secret',
    baseUrl: 'https://api.anthropic.com',
    name: 'Anthropic',
    model: 'claude-opus',
  });

  const second = store.addModel(base.groupId, { model: 'claude-haiku', name: 'Anthropic Haiku' });

  // 同组、不同记录、不同模型
  assert.equal(second.groupId, base.groupId);
  assert.notEqual(second.id, base.id);
  assert.equal(second.model, 'claude-haiku');
  // provider 归属与凭证继承自组内首条:调用方未传 apiKey,底层密钥仍就绪
  assert.equal(second.provider, base.provider);
  assert.equal(second.baseUrl, base.baseUrl);
  assert.equal(store.getDecryptedApiKey(second.id), 'shared-secret');

  // 打平视图里同组现在有两条
  const grouped = store.listProviders().filter((p) => p.groupId === base.groupId);
  assert.equal(grouped.length, 2);
}));

test('addModel inherits connection fields without copying model metadata', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const base = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'shared-secret',
    baseUrl: 'https://example.test/v1',
    model: 'model-a',
    contextWindow: 128_000,
    inputPrice: 1,
    supportsVision: true,
    customHeaders: { 'X-Tenant': 'tenant-a' },
    metadataSource: 'remote',
    metadataSyncedAt: '2026-01-02T03:04:05.000Z',
  });

  const second = store.addModel(base.groupId, {
    model: 'model-b',
    metadataSource: 'models.dev',
    pricingSource: 'models.dev-reference',
    metadataSyncedAt: '2026-01-02T03:04:05.000Z',
  });

  assert.equal(second.baseUrl, base.baseUrl);
  assert.deepEqual(second.customHeaders, { 'X-Tenant': 'tenant-a' });
  assert.equal(store.getDecryptedApiKey(second.id), 'shared-secret');
  assert.equal(second.contextWindow, undefined);
  assert.equal(second.inputPrice, undefined);
  assert.equal(second.supportsVision, undefined);
  assert.equal(second.supportsReasoning, undefined);
  // 未显式声明时仅在渠道能力为 true 时回填；openai/example.test 渠道为 false → 保持 undefined。
  assert.equal(second.supportsPromptCaching, undefined);
  assert.equal(second.metadataSource, 'models.dev');
  assert.equal(second.pricingSource, 'models.dev-reference');
  const persistedSecond = createLlmConfigStore({ configFile }).listProviders()
    .find((item) => item.id === second.id);
  assert.equal(persistedSecond?.metadataSource, 'models.dev');
  assert.equal(persistedSecond?.pricingSource, 'models.dev-reference');

  const annotated = store.updateProvider(second.id, {
    modelLabel: 'Model B',
    contextWindow: 64_000,
    maxOutputTokens: 8_192,
    inputPrice: 1,
    outputPrice: 2,
    cacheWritePrice: 0.5,
    cacheReadPrice: 0.1,
    supportsVision: false,
    supportsReasoning: true,
    supportsPromptCaching: false,
    reasoningParamStyle: 'openai-effort',
    reasoningEffortMap: { low: 1024 },
  });
  assert.equal(annotated.supportsVision, false);
  assert.equal(annotated.supportsReasoning, true);

  const resetToUnknown = store.updateProvider(second.id, {
    modelLabel: null,
    contextWindow: null,
    maxOutputTokens: null,
    inputPrice: null,
    outputPrice: null,
    cacheWritePrice: null,
    cacheReadPrice: null,
    supportsVision: null,
    supportsReasoning: null,
    supportsPromptCaching: null,
    reasoningParamStyle: null,
    reasoningEffortMap: null,
  });
  assert.equal(resetToUnknown.modelLabel, undefined);
  assert.equal(resetToUnknown.contextWindow, undefined);
  assert.equal(resetToUnknown.maxOutputTokens, undefined);
  assert.equal(resetToUnknown.inputPrice, undefined);
  assert.equal(resetToUnknown.outputPrice, undefined);
  assert.equal(resetToUnknown.cacheWritePrice, undefined);
  assert.equal(resetToUnknown.cacheReadPrice, undefined);
  assert.equal(resetToUnknown.supportsVision, undefined);
  assert.equal(resetToUnknown.supportsReasoning, undefined);
  // 回退仅在渠道能力为 true 时生效；openai/example.test 渠道为 false → 保持 undefined。
  assert.equal(resetToUnknown.supportsPromptCaching, undefined);
  assert.equal(resetToUnknown.reasoningParamStyle, undefined);
  assert.equal(resetToUnknown.reasoningEffortMap, undefined);

  const persisted = readPersistedModels(configFile).find((item) => item.id === second.id);
  for (const field of [
    'modelLabel',
    'contextWindow',
    'maxOutputTokens',
    'inputPrice',
    'outputPrice',
    'cacheWritePrice',
    'cacheReadPrice',
    'supportsVision',
    'supportsReasoning',
    'supportsPromptCaching',
    'reasoningParamStyle',
    'reasoningEffortMap',
  ]) {
    assert.equal(Object.hasOwn(persisted, field), false, `${field} removed from persisted record`);
  }

  assert.throws(
    () => store.addModel(base.groupId, { model: 'model-b' }),
    /already exists in provider group/,
  );
}));

test('removing the final model preserves its empty channel and credentials', () => withStore(({
  configFile,
  credentialSecrets,
}) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'oauth_grok',
    model: 'grok-4.5',
  });
  store.setOAuthTokens(provider.id, { access: 'grok-token', refresh: 'grok-refresh' });

  assert.equal(store.removeProvider(provider.id).length, 0);
  assert.equal(store.listGroups().length, 1);
  assert.equal(store.listGroups()[0].groupId, provider.groupId);
  assert.equal(readPersistedModels(configFile).length, 0);
  assert.equal(readPersistedChannels(configFile).length, 1);
  assert.equal(credentialSecrets.has(modelOauthCredentialKey(provider.groupId)), true);

  store.removeGroup(provider.groupId);
  assert.equal(store.listGroups().length, 0);
  assert.equal(readPersistedChannels(configFile).length, 0);
  assert.equal(credentialSecrets.has(modelOauthCredentialKey(provider.groupId)), false);
}));

test('removeGroup deletes every model in the group and reassigns default', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const g1 = store.addProvider({ provider: 'anthropic', authMethod: 'api_key', apiKey: 'k1', model: 'm1' });
  store.addModel(g1.groupId, { model: 'm2' });
  const g2 = store.addProvider({ provider: 'openai', authMethod: 'api_key', apiKey: 'k2', model: 'm3' });
  // g1 组是默认(首个创建),删掉整组后默认应转移到 g2
  store.setDefault(g1.id);

  const remaining = store.removeGroup(g1.groupId);
  assert.equal(remaining.length, 1, 'both models of g1 removed');
  assert.equal(remaining[0].groupId, g2.groupId);
  assert.equal(remaining[0].isDefault, true, 'default reassigned to surviving group');
}));

test('legacy safeStorage secrets migrate to Vault before encrypted fields are removed', () => withStore(({
  configFile,
  credentialSecrets,
}) => {
  const expires = Date.now() + 60_000;
  const tokens = {
    access: 'legacy-access-token',
    refresh: 'legacy-refresh-token',
    expires,
    accountId: 'acct-legacy',
  };
  const encode = (value) => ({
    encrypted: true,
    data: Buffer.from(value, 'utf8').toString('base64'),
  });
  writeFileSync(configFile, JSON.stringify([{
    id: 'legacy-oauth',
    provider: 'openai',
    authMethod: 'oauth_grok',
    name: 'Legacy OAuth',
    baseUrl: 'https://example.test/v1',
    model: 'legacy-model',
    apiKey: encode('legacy-api-key'),
    oauthClientId: 'legacy-client-id',
    oauthClientSecret: encode('legacy-client-secret'),
    oauthTokens: encode(JSON.stringify(tokens)),
    enabled: true,
    isDefault: true,
    createdAt: '2026-01-01T00:00:00.000Z',
  }], null, 2));

  let decryptCount = 0;
  const store = createLlmConfigStore({
    configFile,
    legacySecretDecryptor(stored) {
      decryptCount += 1;
      return Buffer.from(stored.data, 'base64').toString('utf8');
    },
  });

  const [provider] = store.listProviders();
  assert.equal(decryptCount, 2);
  assert.equal(provider.oauthStatus.status, 'connected');
  assert.equal(provider.oauthStatus.accountId, 'acct-legacy');
  assert.equal(credentialSecrets.get(modelApiKeyCredentialKey('legacy-oauth')), 'legacy-api-key');
  assert.deepEqual(
    JSON.parse(credentialSecrets.get(modelOauthCredentialKey('legacy-oauth'))),
    tokens,
  );

  const persistedText = readFileSync(configFile, 'utf8');
  const [persisted] = readPersistedChannels(configFile);
  for (const field of ['apiKey', 'oauthClientSecret', 'oauthTokens']) {
    assert.equal(Object.hasOwn(persisted, field), false, `${field} removed after verified migration`);
  }
  for (const secret of ['legacy-api-key', 'legacy-client-secret', 'legacy-access-token', 'legacy-refresh-token']) {
    assert.equal(persistedText.includes(secret), false, `${secret} absent from provider metadata`);
  }
  assert.equal(persisted.oauthConfigured, true);
  assert.equal(persisted.oauthExpires, expires);
  assert.equal(persisted.oauthAccountId, 'acct-legacy');
  assert.deepEqual(store.getCredential('legacy-oauth'), {
    tokens,
    authMethod: 'oauth_grok',
  });

  store.listProviders();
  assert.equal(decryptCount, 2, 'migration is idempotent and legacy decrypt is not repeated');
}));

test('legacy credential migration failure preserves the source file and rolls Vault back', () => withStore(({
  configFile,
  credentialSecrets,
}) => {
  const original = JSON.stringify([{
    id: 'legacy-failure',
    provider: 'openai',
    authMethod: 'api_key',
    name: 'Legacy failure',
    baseUrl: 'https://example.test/v1',
    model: 'legacy-model',
    apiKey: { encrypted: false, data: 'legacy-api-key' },
    oauthTokens: { encrypted: false, data: '{"access":"legacy-access"}' },
    enabled: true,
    isDefault: true,
    createdAt: '2026-01-01T00:00:00.000Z',
  }], null, 2);
  writeFileSync(configFile, original);

  let failTokenWrite = true;
  const credentialClient = {
    getSecret(key) {
      return credentialSecrets.has(key) ? credentialSecrets.get(key) : null;
    },
    setSecret(key, value) {
      if (failTokenWrite && key === modelOauthCredentialKey('legacy-failure')) {
        failTokenWrite = false;
        throw new Error('injected_credential_failure');
      }
      credentialSecrets.set(key, String(value));
    },
    deleteSecret(key) {
      return credentialSecrets.delete(key);
    },
  };
  const store = createLlmConfigStore({ configFile, credentialClient });

  assert.throws(() => store.listProviders(), /injected_credential_failure/);
  assert.equal(readFileSync(configFile, 'utf8'), original, 'legacy source remains byte-for-byte intact');
  assert.equal(credentialSecrets.size, 0, 'partial Vault writes are rolled back');
}));

test('provider listing uses non-sensitive metadata without unsealing Vault secrets', () => withStore(({
  configFile,
}) => {
  const secrets = new Map();
  let secretReads = 0;
  const credentialClient = {
    getSecret(key) {
      secretReads += 1;
      return secrets.has(key) ? secrets.get(key) : null;
    },
    setSecret(key, value) {
      secrets.set(key, String(value));
    },
    deleteSecret(key) {
      return secrets.delete(key);
    },
  };
  const store = createLlmConfigStore({ configFile, credentialClient });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'render-secret',
    model: 'model-a',
  });
  assert.equal(provider.apiKeyConfigured, true);

  secretReads = 0;
  const listed = store.listProviders();
  assert.equal(secretReads, 0, 'listProviders must not ask the Helper to reveal secrets');
  assert.equal(listed[0].apiKeyConfigured, true);
  assert.equal(listed[0].apiKeyMasked, 'rend...cret');
}));

test('OAuth token updates store only Vault ciphertext references and non-sensitive status metadata', () => withStore(({
  configFile,
  credentialSecrets,
}) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({ provider: 'openai', authMethod: 'oauth_chatgpt' });
  const tokens = {
    access: 'oauth-access-secret',
    refresh: 'oauth-refresh-secret',
    expires: Date.now() + 60_000,
    accountId: 'acct-oauth',
  };

  const connected = store.setOAuthTokens(provider.id, tokens);
  assert.equal(connected.oauthStatus.status, 'connected');
  assert.equal(connected.oauthStatus.accountId, 'acct-oauth');
  assert.deepEqual(
    JSON.parse(credentialSecrets.get(modelOauthCredentialKey(provider.groupId))),
    tokens,
  );
  const persistedText = readFileSync(configFile, 'utf8');
  const [persisted] = readPersistedChannels(configFile);
  assert.equal(Object.hasOwn(persisted, 'oauthTokens'), false);
  assert.equal(persisted.oauthConfigured, true);
  assert.equal(persisted.oauthExpires, tokens.expires);
  assert.equal(persisted.oauthAccountId, 'acct-oauth');
  assert.equal(persistedText.includes(tokens.access), false);
  assert.equal(persistedText.includes(tokens.refresh), false);

  const disconnected = store.setOAuthTokens(provider.id, null);
  assert.equal(disconnected.oauthStatus.status, 'disconnected');
  assert.equal(credentialSecrets.has(modelOauthCredentialKey(provider.groupId)), false);
  const [cleared] = readPersistedModels(configFile);
  assert.equal(cleared.oauthConfigured, false);
  assert.equal(Object.hasOwn(cleared, 'oauthExpires'), false);
  assert.equal(Object.hasOwn(cleared, 'oauthAccountId'), false);
}));


test('group members share one Vault key while duplicates and deletion keep independent lifecycles', () => withStore(({
  configFile,
  credentialSecrets,
}) => {
  const store = createLlmConfigStore({ configFile });
  const first = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'shared-original',
    model: 'model-a',
  });
  const second = store.addModel(first.groupId, { model: 'model-b' });
  const duplicate = store.duplicateProvider(first.id);

  assert.equal(store.getDecryptedApiKey(first.id), 'shared-original');
  assert.equal(store.getDecryptedApiKey(second.id), 'shared-original');
  assert.equal(store.getDecryptedApiKey(duplicate.id), 'shared-original');
  assert.notEqual(duplicate.groupId, first.groupId);

  store.updateProvider(first.id, { apiKey: 'shared-updated' });
  assert.equal(store.getDecryptedApiKey(second.id), 'shared-updated');
  assert.equal(store.getDecryptedApiKey(duplicate.id), 'shared-original');

  store.removeProvider(first.id);
  assert.equal(
    credentialSecrets.get(modelApiKeyCredentialKey(first.groupId)),
    'shared-updated',
    'removing one group member preserves the shared key',
  );
  store.removeGroup(first.groupId);
  assert.equal(credentialSecrets.has(modelApiKeyCredentialKey(first.groupId)), false);
  assert.equal(
    credentialSecrets.get(modelApiKeyCredentialKey(duplicate.groupId)),
    'shared-original',
    'deleting the source group does not delete the duplicate key',
  );
  store.removeGroup(duplicate.groupId);
  assert.equal(credentialSecrets.has(modelApiKeyCredentialKey(duplicate.groupId)), false);
}));

test('credential Helper failures abort writes without plaintext fallback', () => withStore(({ configFile }) => {
  const credentialClient = {
    getSecret() {
      throw new Error('credential_helper_unavailable');
    },
    setSecret() {
      throw new Error('credential_helper_unavailable');
    },
    deleteSecret() {
      throw new Error('credential_helper_unavailable');
    },
  };
  const store = createLlmConfigStore({ configFile, credentialClient });

  assert.throws(
    () => store.addProvider({
      provider: 'openai',
      authMethod: 'api_key',
      apiKey: 'must-never-be-plaintext',
      model: 'model-a',
    }),
    /credential_helper_unavailable/,
  );
  assert.equal(existsSync(configFile), false, 'provider metadata is not written after Helper failure');
}));

test('model option values persist per model and legacy configs remain readable', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const base = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'sk-test',
    model: 'model-a',
    modelOptions: [{
      id: 'contextTier',
      label: 'Context',
      kind: 'select',
      defaultValue: '200K',
      choices: [{ value: '200K', label: '200K' }],
    }],
    modelOptionValues: { contextTier: '200K', retries: 2, streaming: true, ignored: null },
  });
  assert.deepEqual(base.modelOptions?.map((option) => option.id), ['contextTier']);
  assert.deepEqual(base.modelOptionValues, { contextTier: '200K', retries: 2, streaming: true });

  const updated = store.updateProvider(base.id, {
    modelOptions: [{
      id: 'contextTier',
      label: 'Context',
      kind: 'select',
      defaultValue: '400K',
      choices: [{ value: '400K', label: '400K' }],
    }],
    modelOptionValues: { contextTier: '1M', invalid: { nested: true } },
  });
  assert.equal(updated.modelOptions?.[0]?.defaultValue, '400K');
  assert.deepEqual(updated.modelOptionValues, { contextTier: '1M' });

  const second = store.addModel(base.groupId, {
    model: 'model-b',
    modelOptionValues: { contextTier: '400K' },
  });
  assert.deepEqual(second.modelOptionValues, { contextTier: '400K' });
  assert.deepEqual(store.listProviders().find((item) => item.id === base.id)?.modelOptionValues, { contextTier: '1M' });

  const persisted = readPersistedModels(configFile);
  assert.deepEqual(persisted.find((item) => item.id === base.id)?.modelOptionValues, { contextTier: '1M' });
  assert.deepEqual(persisted.find((item) => item.id === second.id)?.modelOptionValues, { contextTier: '400K' });

  delete persisted[0].modelOptionValues;
  writeFileSync(configFile, JSON.stringify(persisted, null, 2), 'utf8');
  assert.equal(store.listProviders().find((item) => item.id === persisted[0].id)?.modelOptionValues, undefined);
}));



test('backfillMissingPricingFromModelsDev fills only blank price fields and persists', async () => withStore(async ({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    name: 'OpenAI Compatible',
    provider: 'openai',
    baseUrl: 'https://example.com/v1',
    model: 'gpt-5.4',
    apiKey: 'sk-test',
    inputPrice: 9,
  });
  assert.equal(provider.inputPrice, 9);
  assert.equal(provider.outputPrice, undefined);

  const result = await store.backfillMissingPricingFromModelsDev({
    fetchImpl: async () => ({
      ok: true,
      json: async () => ({
        openai: {
          models: {
            'gpt-5.4': {
              id: 'gpt-5.4',
              name: 'GPT 5.4',
              cost: { input: 2.5, output: 10, cache_read: 0.25, cache_write: 3 },
            },
          },
        },
      }),
    }),
  });

  assert.equal(result.updated, 1);
  assert.equal(result.examined, 1);
  const reloaded = store.listProviders().find((item) => item.id === provider.id);
  assert.equal(reloaded.inputPrice, 9); // existing value preserved
  assert.equal(reloaded.outputPrice, 10);
  assert.equal(reloaded.cacheReadPrice, 0.25);
  assert.equal(reloaded.cacheWritePrice, 3);
  assert.equal(reloaded.pricingSource, 'models.dev-reference');

  const persisted = JSON.parse(readFileSync(configFile, 'utf8'));
  const models = Array.isArray(persisted) ? persisted : persisted.models;
  const saved = models.find((item) => item.id === provider.id);
  assert.equal(saved.inputPrice, 9);
  assert.equal(saved.outputPrice, 10);
}));

test('backfillMissingPricingFromModelsDev matches canonical model ids', async () => withStore(async ({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    name: 'OpenAI Compatible',
    provider: 'openai',
    baseUrl: 'https://example.com/v1',
    model: 'GPT_5_4',
    apiKey: 'sk-test',
  });
  assert.equal(provider.inputPrice, undefined);

  await store.backfillMissingPricingFromModelsDev({
    fetchImpl: async () => ({
      ok: true,
      json: async () => ({
        openai: {
          models: {
            'gpt-5.4': {
              id: 'gpt-5.4',
              cost: { input: 2.5, output: 10 },
            },
          },
        },
      }),
    }),
  });

  const reloaded = store.listProviders().find((item) => item.id === provider.id);
  assert.equal(reloaded.inputPrice, 2.5);
  assert.equal(reloaded.outputPrice, 10);
}));

test('backfillMissingPricingFromModelsDev does not thrash ChatGPT subscription cacheWritePrice', async () => withStore(async ({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    name: 'ChatGPT',
    provider: 'openai',
    authMethod: 'oauth_chatgpt',
    model: 'gpt-5.4',
  });
  // Seed main prices so the only missing field is cacheWrite (subscription-cleared).
  store.updateProvider(provider.id, {
    inputPrice: 2.5,
    outputPrice: 15,
    cacheReadPrice: 0.25,
    pricingSource: 'models.dev-reference',
  });

  const fetchImpl = async () => ({
    ok: true,
    json: async () => ({
      openai: {
        models: {
          'gpt-5.4': {
            id: 'gpt-5.4',
            cost: {
              input: 2.5,
              output: 15,
              cache_read: 0.25,
              cache_write: 6.25,
            },
          },
        },
      },
    }),
  });

  const first = await store.backfillMissingPricingFromModelsDev({ fetchImpl, cacheTtlMs: 0 });
  const second = await store.backfillMissingPricingFromModelsDev({ fetchImpl, cacheTtlMs: 0 });
  assert.equal(first.updated, 0);
  assert.equal(second.updated, 0);

  const reloaded = store.listProviders().find((item) => item.id === provider.id);
  assert.equal(reloaded.cacheWritePrice, undefined);
  assert.equal(reloaded.inputPrice, 2.5);
  assert.equal(reloaded.outputPrice, 15);
  assert.equal(reloaded.cacheReadPrice, 0.25);
}));

test('backfillMissingPricingFromModelsDev backfills gpt-6.3-astra vision, window, effort and pricing idempotently', async () => withStore(async ({ dir, configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const provider = store.addProvider({
    name: 'OpenAI API',
    channelId: 'openai',
    provider: 'openai',
    authMethod: 'api_key',
    baseUrl: 'https://api.openai.com/v1',
    model: 'gpt-5.4',
    apiKey: 'sk-test',
  });
  const added = store.addModel(provider.groupId, {
    model: 'gpt-6.3-astra',
  });

  // Unknown capability/window fields must stay undefined on addProvider/addModel save so backfill can populate them.
  assert.equal(added.supportsVision, undefined);
  assert.equal(added.supportsReasoning, undefined);
  assert.equal(added.contextWindow, undefined);
  assert.equal(added.maxOutputTokens, undefined);
  assert.equal(added.inputPrice, undefined);

  const cachePath = path.join(dir, 'cache', 'models-dev-registry.json');
  const first = await store.backfillMissingPricingFromModelsDev({ cachePath });
  assert.equal(first.updated, 2);
  assert.equal(first.examined, 2);

  const reloaded = store.listProviders().find((item) => item.id === added.id);
  assert.equal(reloaded.supportsVision, true);
  assert.equal(reloaded.supportsReasoning, true);
  assert.equal(reloaded.contextWindow, 1_050_000);
  assert.equal(reloaded.maxOutputTokens, 128_000);
  assert.deepEqual(reloaded.reasoningEffortValues, ['low', 'medium', 'high', 'xhigh', 'max']);
  assert.equal(typeof reloaded.inputPrice, 'number');
  assert.equal(typeof reloaded.outputPrice, 'number');
  assert.equal(reloaded.pricingSource, 'models.dev-reference');
  assert.equal(reloaded.metadataSource, 'models.dev');

  // Verify persistence on disk and strict idempotency on second run.
  const persisted = JSON.parse(readFileSync(configFile, 'utf8'));
  const saved = (Array.isArray(persisted) ? persisted : persisted.models).find((item) => item.id === added.id);
  assert.equal(saved.supportsVision, true);
  assert.equal(saved.contextWindow, 1_050_000);
  assert.equal(saved.maxOutputTokens, 128_000);

  const second = await store.backfillMissingPricingFromModelsDev({ cachePath });
  assert.equal(second.updated, 0);
  assert.equal(second.examined, 2);
}));

test('backfillMissingPricingFromModelsDev refreshes on cache miss within 24h TTL, enforces 10-minute cooldown, and retries after cooldown', async () => withStore(async ({ dir, configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const cachePath = path.join(dir, 'cache', 'models-dev-registry.json');
  let currentTime = 1_700_000_000_000;
  const now = () => currentTime;
  let remoteCalls = 0;

  try {
    resetModelsDevRegistryCacheForTests();
    // Seed a warm 24h disk cache containing only gpt-7.5-cached, then clear in-memory state.
    await fetchModelsDevRegistry({
      fetchImpl: async () => ({
        ok: true,
        json: async () => ({
          openai: {
            models: {
              'gpt-7.5-cached': {
                id: 'gpt-7.5-cached',
                name: 'GPT-7.5 Cached',
                reasoning: true,
                modalities: { input: ['text', 'image'] },
                limit: { context: 512_000, output: 64_000 },
                cost: { input: 4, output: 20 },
              },
            },
          },
        }),
      }),
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    resetModelsDevRegistryCacheForTests();

    const base = store.addProvider({
      name: 'OpenAI API',
      channelId: 'openai',
      provider: 'openai',
      authMethod: 'api_key',
      baseUrl: 'https://api.openai.com/v1',
      model: 'gpt-7.5-cached',
      apiKey: 'sk-test',
    });
    const newlyPublished = store.addModel(base.groupId, {
      model: 'gpt-7.6-new-online',
    });

    const payloads = [
      {
        openai: {
          models: {
            'gpt-7.5-cached': {
              id: 'gpt-7.5-cached',
              name: 'GPT-7.5 Cached',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 512_000, output: 64_000 },
              cost: { input: 4, output: 20 },
            },
            'gpt-7.6-new-online': {
              id: 'gpt-7.6-new-online',
              name: 'GPT-7.6 New Online',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 1_050_000, output: 128_000 },
              reasoning_options: [{ type: 'effort', values: ['low', 'high', 'max'] }],
              cost: { input: 6, output: 30, cache_read: 0.6 },
            },
          },
        },
      },
      {
        openai: {
          models: {
            'gpt-7.5-cached': {
              id: 'gpt-7.5-cached',
              name: 'GPT-7.5 Cached',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 512_000, output: 64_000 },
              cost: { input: 4, output: 20 },
            },
            'gpt-7.7-post-cooldown': {
              id: 'gpt-7.7-post-cooldown',
              name: 'GPT-7.7 Post Cooldown',
              reasoning: true,
              modalities: { input: ['text', 'image'] },
              limit: { context: 2_000_000, output: 256_000 },
              cost: { input: 9, output: 45 },
            },
          },
        },
      },
    ];
    const fetchImpl = async () => {
      const payload = payloads[Math.min(remoteCalls, payloads.length - 1)];
      remoteCalls += 1;
      return { ok: true, json: async () => payload };
    };

    // 1. Inside 24h TTL, missing saved model triggers 1 remote sync and backfills metadata.
    currentTime += 60_000;
    const first = await store.backfillMissingPricingFromModelsDev({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(remoteCalls, 1);
    assert.equal(first.updated, 2);
    const reloadedNew = store.listProviders().find((item) => item.id === newlyPublished.id);
    assert.equal(reloadedNew.supportsVision, true);
    assert.equal(reloadedNew.contextWindow, 1_050_000);
    assert.equal(reloadedNew.maxOutputTokens, 128_000);
    assert.deepEqual(reloadedNew.reasoningEffortValues, ['low', 'high', 'max']);
    assert.equal(reloadedNew.inputPrice, 6);
    assert.equal(reloadedNew.outputPrice, 30);

    // 2. Inside 10-minute cooldown, adding a private model must NOT re-trigger remote fetch.
    store.addModel(base.groupId, { model: 'corp-private-saved-model' });
    currentTime += 4 * 60 * 1000;
    const second = await store.backfillMissingPricingFromModelsDev({
      registryFetchImpl: fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(remoteCalls, 1);
    assert.equal(second.updated, 0);

    // 3. Once 10-minute cooldown passes (still within 24h TTL), another miss triggers 1 remote sync.
    const postCooldownModel = store.addModel(base.groupId, { model: 'gpt-7.7-post-cooldown' });
    currentTime += DEFAULT_MISS_REFRESH_COOLDOWN_MS;
    const third = await store.backfillMissingPricingFromModelsDev({
      fetchImpl,
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(remoteCalls, 2);
    assert.equal(third.updated, 1);
    const reloadedPost = store.listProviders().find((item) => item.id === postCooldownModel.id);
    assert.equal(reloadedPost.contextWindow, 2_000_000);
    assert.equal(reloadedPost.inputPrice, 9);
  } finally {
    resetModelsDevRegistryCacheForTests();
  }
}));

test('backfillMissingPricingFromModelsDev degrades gracefully on miss-refresh failure and keeps offline path intact', async () => withStore(async ({ dir, configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const cachePath = path.join(dir, 'cache', 'models-dev-registry.json');
  let currentTime = 1_700_000_000_000;
  const now = () => currentTime;
  let remoteCalls = 0;

  try {
    resetModelsDevRegistryCacheForTests();
    await fetchModelsDevRegistry({
      fetchImpl: async () => {
        remoteCalls += 1;
        return {
          ok: true,
          json: async () => ({
            openai: {
              models: {
                'gpt-7.5-preserved': {
                  id: 'gpt-7.5-preserved',
                  name: 'GPT-7.5 Preserved',
                  reasoning: true,
                  modalities: { input: ['text', 'image'] },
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
    assert.equal(remoteCalls, 1);

    const cachedModel = store.addProvider({
      name: 'OpenAI API',
      channelId: 'openai',
      provider: 'openai',
      authMethod: 'api_key',
      baseUrl: 'https://api.openai.com/v1',
      model: 'gpt-7.5-preserved',
      apiKey: 'sk-test',
    });
    const bundledModel = store.addModel(cachedModel.groupId, { model: 'gpt-6.3-astra' });
    const privateModel = store.addModel(cachedModel.groupId, { model: 'corp-private-offline' });

    // Advance past cooldown (inside 24h TTL) and fail the remote miss-refresh.
    currentTime += DEFAULT_MISS_REFRESH_COOLDOWN_MS;
    const result = await store.backfillMissingPricingFromModelsDev({
      fetchImpl: async () => {
        remoteCalls += 1;
        throw new Error('models.dev unreachable');
      },
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(remoteCalls, 2);
    assert.equal(result.updated, 2);
    assert.equal(result.examined, 3);
    const rows = store.listProviders();
    assert.equal(rows.find((item) => item.id === cachedModel.id)?.contextWindow, 512_000);
    assert.equal(rows.find((item) => item.id === bundledModel.id)?.supportsVision, true);
    assert.equal(rows.find((item) => item.id === privateModel.id)?.inputPrice, undefined);

    // Offline / no-fetchImpl call path stays intact and performs no network I/O.
    currentTime += DEFAULT_MISS_REFRESH_COOLDOWN_MS;
    const offline = await store.backfillMissingPricingFromModelsDev({
      cachePath,
      cacheTtlMs: DEFAULT_CACHE_TTL_MS,
      now,
    });
    assert.equal(remoteCalls, 2);
    assert.equal(offline.updated, 0);
    assert.equal(offline.examined, 3);

    // When no models need backfill, backfillMissingPricingFromModelsDev must not acquire the write lock.
    const lockDir = `${configFile}.lock`;
    mkdirSync(lockDir, { mode: 0o700 });
    try {
      const noLockNeeded = await store.backfillMissingPricingFromModelsDev({
        cachePath,
        cacheTtlMs: DEFAULT_CACHE_TTL_MS,
        now,
      });
      assert.equal(noLockNeeded.updated, 0);
      assert.equal(noLockNeeded.examined, 3);
      assert.equal(noLockNeeded.skipped, false);
    } finally {
      rmSync(lockDir, { recursive: true, force: true });
    }
  } finally {
    resetModelsDevRegistryCacheForTests();
  }
}));


test('duplicateModel clones model metadata in the same group with -copy model id', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const base = store.addProvider({
    provider: 'anthropic',
    authMethod: 'api_key',
    apiKey: 'shared-secret',
    baseUrl: 'https://api.anthropic.com',
    name: 'Claude Opus',
    model: 'claude-opus-4-8',
    modelLabel: 'Claude Opus 4.8',
    contextWindow: 1_000_000,
    maxOutputTokens: 128_000,
    inputPrice: 5,
    outputPrice: 25,
    cacheWritePrice: 6.25,
    cacheReadPrice: 0.5,
    supportsVision: true,
    supportsReasoning: true,
    supportsPromptCaching: false,
    metadataSource: 'remote',
    pricingSource: 'manual',
    metadataSyncedAt: '2026-01-02T03:04:05.000Z',
  });
  store.setDefault(base.id);

  const copy = store.duplicateModel(base.id);

  assert.equal(copy.groupId, base.groupId);
  assert.notEqual(copy.id, base.id);
  assert.equal(copy.model, 'claude-opus-4-8-copy');
  assert.match(copy.name, /\(Copy\)/);
  assert.match(copy.modelLabel, /\(Copy\)/);
  assert.equal(copy.isDefault, false);
  assert.equal(store.listProviders().find((p) => p.id === base.id)?.isDefault, true);
  assert.equal(copy.contextWindow, 1_000_000);
  assert.equal(copy.maxOutputTokens, 128_000);
  assert.equal(copy.inputPrice, 5);
  assert.equal(copy.outputPrice, 25);
  assert.equal(copy.cacheWritePrice, 6.25);
  assert.equal(copy.cacheReadPrice, 0.5);
  assert.equal(copy.supportsVision, true);
  assert.equal(copy.supportsReasoning, true);
  assert.equal(copy.supportsPromptCaching, false);
  assert.equal(copy.metadataSource, 'remote');
  assert.equal(copy.pricingSource, 'manual');
  assert.equal(copy.baseUrl, base.baseUrl);
  assert.equal(store.getDecryptedApiKey(copy.id), 'shared-secret');

  const grouped = store.listProviders().filter((p) => p.groupId === base.groupId);
  assert.equal(grouped.length, 2);
}));

test('duplicateModel increments model id when -copy already exists', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const base = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'k',
    model: 'gpt-x',
    name: 'GPT X',
  });
  store.addModel(base.groupId, { model: 'gpt-x-copy', name: 'GPT X (Copy)' });

  const copy = store.duplicateModel(base.id);
  assert.equal(copy.model, 'gpt-x-copy-2');
  assert.equal(copy.groupId, base.groupId);

  const copy3 = store.duplicateModel(base.id);
  assert.equal(copy3.model, 'gpt-x-copy-3');
}));

test('duplicateModel throws when source id is missing', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  assert.throws(() => store.duplicateModel('missing-id'), /Provider missing-id not found/);
}));


test('updateProvider renames model id within the same group', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const base = store.addProvider({
    provider: 'anthropic',
    authMethod: 'api_key',
    apiKey: 'k',
    model: 'claude-a',
    modelLabel: 'Claude A',
  });
  const updated = store.updateProvider(base.id, {
    model: 'claude-b',
    modelLabel: 'Claude B',
  });
  assert.equal(updated.model, 'claude-b');
  assert.equal(updated.modelLabel, 'Claude B');
  assert.equal(updated.groupId, base.groupId);
}));

test('updateProvider rejects empty model id', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const base = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'k',
    model: 'gpt-a',
  });
  assert.throws(() => store.updateProvider(base.id, { model: '   ' }), /model is required/);
}));

test('updateProvider rejects model id that already exists in the same group', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const base = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'k',
    model: 'model-a',
  });
  store.addModel(base.groupId, { model: 'model-b' });
  assert.throws(
    () => store.updateProvider(base.id, { model: 'model-b' }),
    /already exists in provider group/,
  );
  // 保留自身 model id 允许。
  const same = store.updateProvider(base.id, { model: 'model-a', modelLabel: 'A' });
  assert.equal(same.model, 'model-a');
  assert.equal(same.modelLabel, 'A');
}));

test('getApiKeyRequestConfig keeps the chat plane and appends the DeepSeek catalog plane override', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const deepseek = store.addProvider({
    provider: 'anthropic',
    channelId: 'deepseek',
    authMethod: 'api_key',
    apiKey: 'deepseek-test-key',
  });
  const config = store.getApiKeyRequestConfig(deepseek.id);
  // 对话平面不变：Anthropic 兼容端点 + x-api-key。
  assert.equal(config.wire, 'anthropic-messages');
  assert.equal(config.baseUrl, 'https://api.deepseek.com/anthropic');
  assert.equal(config.headers['x-api-key'], 'deepseek-test-key');
  // 目录平面覆盖：OpenAI 兼容端点 + Bearer。
  assert.deepEqual(config.modelCatalog, {
    channelId: 'deepseek',
    wire: 'openai-chat',
    baseUrl: 'https://api.deepseek.com',
    headers: { Authorization: 'Bearer deepseek-test-key' },
  });
}));

test('getApiKeyRequestConfig leaves catalog config untouched for channels without an override', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const gateway = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'gateway-test-key',
    baseUrl: 'https://gateway.example/v1',
    model: 'model-a',
  });
  const config = store.getApiKeyRequestConfig(gateway.id);
  assert.equal(config.wire, 'openai-chat');
  assert.equal(config.baseUrl, 'https://gateway.example/v1');
  assert.equal(config.headers.Authorization, 'Bearer gateway-test-key');
  assert.equal(config.modelCatalog, undefined);
}));

test('synced reasoning levels expose off aliases, keep safe custom ids, and fall back for invalid declarations', async () => withStore(async ({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const created = store.addProvider({
    provider: 'anthropic',
    channelId: 'glm-coding-plan-cn',
    name: 'GLM Coding Plan',
    model: 'glm-5.4',
    apiKey: 'key-test',
    reasoningEffortValues: [' High ', 'none', 'minimal', 'low', 'max', 'max', 'unsupported'],
  });
  assert.deepEqual(created.reasoningEffortLevels, ['off', 'low', 'high', 'max', 'unsupported']);
  assert.deepEqual(created.reasoningEffortValues, [' High ', 'none', 'minimal', 'low', 'max', 'max', 'unsupported']);

  const updated = store.updateProvider(created.id, { reasoningEffortValues: ['', '   ', '\n', '\u0001'] });
  assert.deepEqual(updated.reasoningEffortLevels, ['off', 'low', 'default', 'high', 'xhigh']);
}));

test('reasoningEffortValues stays model-scoped across readAll/writeAll round trips', async () => withStore(async ({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const created = store.addProvider({
    provider: 'OpenCode Go',
    channelId: 'opencode-go',
    name: 'OpenCode Go',
    model: 'deepseek-flash',
    apiKey: 'key-test',
    reasoningEffortValues: ['low', 'high', 'max'],
  });
  assert.deepEqual(created.reasoningEffortValues, ['low', 'high', 'max']);

  // 写盘后：值在模型条目上，不在渠道条目上。
  const persisted = JSON.parse(readFileSync(configFile, 'utf8'));
  const channel = persisted.channels.find((c) => c.id === created.groupId);
  const model = persisted.models.find((m) => m.id === created.id);
  assert.equal(channel.reasoningEffortValues, undefined);
  assert.deepEqual(model.reasoningEffortValues, ['low', 'high', 'max']);

  // 渠道级脏值（历史版本写入）不应覆盖模型级声明，且会被清洗。
  channel.reasoningEffortValues = ['minimal', 'low', 'medium', 'high', 'xhigh'];
  writeFileSync(configFile, JSON.stringify(persisted));
  const reloaded = store.listProviders().find((p) => p.id === created.id);
  assert.deepEqual(reloaded.reasoningEffortValues, ['low', 'high', 'max']);
  const cleaned = JSON.parse(readFileSync(configFile, 'utf8'));
  const cleanedChannel = cleaned.channels.find((c) => c.id === created.groupId);
  assert.equal(cleanedChannel.reasoningEffortValues, undefined);
}));

test('refreshOAuthTokens syncs stale oauthExpires hints across the group without requiring Vault rewrite', async () => withStore(async ({
  configFile,
  credentialSecrets,
}) => {
  const store = createLlmConfigStore({ configFile });
  const first = store.addProvider({
    provider: 'openai',
    channelId: 'grok',
    authMethod: 'oauth_grok',
    model: 'grok-4.7',
  });
  const second = store.addModel(first.groupId, { model: 'grok-4.7-build-fast' });
  const expiredAt = Date.now() - 86_400_000;
  const freshAt = Date.now() + 3_600_000;

  // Persist stale expired hint on disk while Vault already holds fresh tokens (e.g. renewed by another host).
  store.setOAuthTokens(first.id, {
    access: 'old-access',
    refresh: 'old-refresh',
    expires: expiredAt,
    scope: 'api:access',
  });
  credentialSecrets.set(modelOauthCredentialKey(first.groupId), JSON.stringify({
    access: 'fresh-vault-access',
    refresh: 'fresh-vault-refresh',
    expires: freshAt,
    scope: 'api:access',
  }));

  assert.equal(store.listProviders().find((p) => p.id === first.id)?.oauthStatus?.status, 'expired');
  assert.equal(store.listProviders().find((p) => p.id === second.id)?.oauthStatus?.status, 'expired');

  const cred = store.getCredential(first.id);
  const renewed = await store.refreshOAuthTokens(first.id, cred.tokens, async () => {
    throw new Error('should not hit network when Vault token is already fresh');
  });
  assert.equal(renewed.refreshed, false);
  assert.equal(renewed.tokens.access, 'fresh-vault-access');

  // Hints in llm-providers.json are now healed across all models in the group.
  for (const item of store.listProviders()) {
    assert.equal(item.oauthStatus?.status, 'connected');
  }
  const [persistedChannel] = readPersistedChannels(configFile);
  assert.equal(persistedChannel.oauthExpires, freshAt);
}));

test('provider and model writes preserve the Core budget and explicit manual prices', () => withStore(async ({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const item = store.addProvider({
    groupId: 'google', provider: 'google', channelId: 'google-ai', authMethod: 'api_key',
    name: 'Gemini', baseUrl: 'https://generativelanguage.googleapis.com', model: 'gemini-2.5-pro',
    inputPrice: 9, outputPrice: 27, cacheReadPrice: 3, pricingSource: 'manual',
  });
  const budget = { enabled: true, monthlyLimitUsd: '200.00', policy: 'warn_only',
    anchor: { source: 'manual', periodKey: '2026-11', capturedAtUtc: '2026-11-25T12:00:00Z', amountUsd: '102.58' } };
  const document = JSON.parse(readFileSync(configFile, 'utf8'));
  document.channels[0].spendBudget = budget;
  writeFileSync(configFile, JSON.stringify(document));
  store.updateProvider(item.id, { modelLabel: 'Official label', metadataSource: 'remote',
    pricingSource: 'gemini-official-reference', inputPrice: 1.25, outputPrice: 10, cacheReadPrice: 0.125 });
  store.addModel('google', { model: 'gemini-2.5-flash', pricingSource: 'gemini-official-reference', inputPrice: 0.3 });
  store.updateProvider(item.id, { name: 'Google AI', modelLabel: 'Manual label', metadataSource: 'manual' });
  const row = readPersistedModels(configFile).find(model => model.id === item.id);
  assert.deepEqual(readPersistedChannels(configFile)[0].spendBudget, budget);
  assert.equal(row.pricingSource, 'manual');
  assert.equal(row.inputPrice, 9);
  assert.equal(row.outputPrice, 27);
  assert.equal(row.cacheReadPrice, 3);
  assert.equal(row.modelLabel, 'Manual label');
}));

test('connection diagnostics redact an echoed credential before truncating the response', () => withStore(async ({ configFile }) => {
  const apiKey = 'fixture-credential-only-with-an-uncommon-format';
  const store = createLlmConfigStore({ configFile,
    providerFetch: async () => new Response(' '.repeat(185) + apiKey, { status: 401 }),
  });
  const provider = store.addProvider({ provider: 'openai', model: 'fixture', apiKey });
  const result = await store.testConnection(provider.id);
  assert.equal(result.success, false);
  assert.equal(result.error.includes(apiKey.slice(0, 15)), false);
  assert.equal(readFileSync(configFile, 'utf8').includes(apiKey.slice(0, 15)), false);
}));

test('OpenAI connection probes use max_completion_tokens and a responses minimum of 16', () => withStore(async ({ configFile }) => {
  const calls = [];
  const store = createLlmConfigStore({
    configFile,
    providerFetch: async (url, init) => {
      calls.push({ url, body: JSON.parse(init.body) });
      return new Response(JSON.stringify({ model: 'gpt-6.2-sol' }), { status: 200 });
    },
  });
  for (const model of ['gpt-6.2-sol', 'gpt-6.2-astra', 'o3-mini']) {
    calls.length = 0;
    const provider = store.addProvider({
      provider: 'openai',
      authMethod: 'api_key',
      apiKey: 'sk-test',
      baseUrl: 'https://api.openai.com/v1',
      model,
    });
    const result = await store.testConnection(provider.id);
    assert.equal(result.success, true, model);
    assert.equal(calls[0].body.max_completion_tokens, 16, model);
    assert.equal(calls[0].body.max_tokens, undefined, model);
  }

  calls.length = 0;
  const responses = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'sk-test',
    baseUrl: 'https://api.openai.com/v1',
    model: 'gpt-6.2-astra',
    wireOverride: 'openai-responses',
  });
  assert.equal((await store.testConnection(responses.id)).success, true);
  assert.equal(calls[0].url, 'https://api.openai.com/v1/responses');
  assert.equal(calls[0].body.max_output_tokens, 16);
}));

test('unknown OpenAI models retry once when max_tokens is rejected', () => withStore(async ({ configFile }) => {
  const calls = [];
  const store = createLlmConfigStore({
    configFile,
    providerFetch: async (_url, init) => {
      const body = JSON.parse(init.body);
      calls.push(body);
      if (body.max_tokens) {
        return new Response(JSON.stringify({
          error: {
            message: "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
            type: 'invalid_request_error',
            param: 'max_tokens',
          },
        }), { status: 400 });
      }
      return new Response(JSON.stringify({ model: body.model, choices: [{ message: { content: 'ok' } }] }), { status: 200 });
    },
  });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'sk-secret-value',
    baseUrl: 'https://api.openai.com/v1',
    model: 'future-gateway-model',
  });
  const tested = await store.testConnection(provider.id);
  assert.equal(tested.success, true);
  assert.equal(calls[0].max_tokens, 1);
  assert.equal(calls[1].max_completion_tokens, 16);
  assert.equal(calls.length, 2);

  calls.length = 0;
  const completed = await store.completePrompt({ id: provider.id, prompt: 'say hi' });
  assert.equal(completed.success, true);
  assert.equal(completed.text, 'ok');
  assert.equal(calls[0].max_tokens >= 64, true);
  assert.equal(calls[0].temperature, 0.2);
  assert.equal(calls[1].max_completion_tokens, calls[0].max_tokens);
  assert.equal(calls[1].temperature, 0.2);
  assert.equal(calls.length, 2);
}));

test('completePrompt omits temperature for models that use max_completion_tokens', () => withStore(async ({ configFile }) => {
  const calls = [];
  const store = createLlmConfigStore({
    configFile,
    providerFetch: async (_url, init) => {
      calls.push(JSON.parse(init.body));
      return new Response(JSON.stringify({ choices: [{ message: { content: 'done' } }] }), { status: 200 });
    },
  });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey: 'sk-test',
    baseUrl: 'https://api.openai.com/v1',
    model: 'gpt-6.2-sol',
  });
  const result = await store.completePrompt({ id: provider.id, prompt: 'say hi', maxTokens: 80 });
  assert.equal(result.success, true);
  assert.equal(calls[0].max_completion_tokens, 80);
  assert.equal(calls[0].max_tokens, undefined);
  assert.equal(calls[0].temperature, undefined);
}));

test('completePrompt drops a rejected temperature on one retry and still redacts secrets', () => withStore(async ({ configFile }) => {
  const calls = [];
  const apiKey = 'sk-temperature-secret';
  const store = createLlmConfigStore({
    configFile,
    providerFetch: async (_url, init) => {
      const body = JSON.parse(init.body);
      calls.push(body);
      if (body.temperature !== undefined) {
        return new Response(`Unsupported parameter: 'temperature' is not supported. key ${apiKey}`, { status: 400 });
      }
      return new Response(JSON.stringify({ choices: [{ message: { content: 'plain' } }] }), { status: 200 });
    },
  });
  const provider = store.addProvider({
    provider: 'openai',
    authMethod: 'api_key',
    apiKey,
    baseUrl: 'https://gateway.example/v1',
    model: 'legacy-chat',
  });
  const result = await store.completePrompt({ id: provider.id, prompt: 'say hi' });
  assert.equal(result.success, true);
  assert.equal(result.text, 'plain');
  assert.equal(calls.length, 2);
  assert.equal(calls[1].temperature, undefined);
  assert.equal(calls[1].max_tokens, calls[0].max_tokens);
}));

test('ChatGPT imported and manual models survive reload without replacing the default', () => withStore(({ configFile }) => {
  const store = createLlmConfigStore({ configFile });
  const head = store.addProvider({ provider:'openai', authMethod:'oauth_chatgpt' });
  const group = head.groupId ?? head.id;
  const levels = ['low','medium','high','xhigh','max','ultra','persistent'];
  store.addModel(group,{model:'gpt-6.3-astra',metadataSource:'remote',contextWindow:333333,reasoningEffortValues:levels,reasoningDefaultEffort:'medium'});
  store.addModel(group,{model:'gpt-6.9-future',metadataSource:'manual'});
  const rows = createLlmConfigStore({configFile}).listProviders();
  assert.equal(rows.find(m=>m.isDefault).model,'gpt-6.2-astra');
  const remote=rows.find(m=>m.model==='gpt-6.3-astra');
  assert.equal(remote.contextWindow,333333);
  assert.deepEqual(remote.reasoningEffortValues,levels);
  assert.equal(rows.find(m=>m.model==='gpt-6.9-future').metadataSource,'manual');
}));
