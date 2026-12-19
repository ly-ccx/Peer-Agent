import assert from 'node:assert/strict';
import test from 'node:test';
import { createDataIpcRegistrations } from './register-data-ipc.mjs';

function createHarness() {
  const calls = [];
  const port = (name) => (...args) => {
    calls.push([name, ...args]);
    return name;
  };
  const registrations = createDataIpcRegistrations({
    conversations: {
      list: port('conversations.list'),
      search: port('conversations.search'),
      create: port('conversations.create'),
      get: port('conversations.get'),
      updateTitle: port('conversations.updateTitle'),
      updateMode: port('conversations.updateMode'),
      updateFastMode: port('conversations.updateFastMode'),
      updatePreferredExecutionIsolation: port('conversations.updatePreferredExecutionIsolation'),
      updateModelEffort: port('conversations.updateModelEffort'),
      appendMessage: port('conversations.appendMessage'),
      updateLastMessage: port('conversations.updateLastMessage'),
      replaceMessages: port('conversations.replaceMessages'),
      archive: port('conversations.archive'),
      restore: port('conversations.restore'),
      pin: port('conversations.pin'),
      unpin: port('conversations.unpin'),
      reorderPinned: port('conversations.reorderPinned'),
      autoArchive: port('conversations.autoArchive'),
      remove: port('conversations.remove'),
      addUsage: port('conversations.addUsage'),
    },
    promptSnapshots: {
      list: port('prompt.list'),
      get: port('prompt.get'),
      listContextEpochs: port('prompt.listContextEpochs'),
      listContextEpochEvents: port('prompt.listContextEpochEvents'),
      getContextEpochChain: port('prompt.getContextEpochChain'),
    },
    runtime: {
      runtimeList: port('runtime.list'),
      runtimeManifestsList: port('runtime.manifests.list'),
      runtimeInstancesList: port('runtime.instances.list'),
      runtimeInstancesUpsert: port('runtime.instances.upsert'),
      runtimeInstancesDelete: port('runtime.instances.delete'),
      runtimeInstancesSetDefault: port('runtime.instances.setDefault'),
      runtimeInstancesProbe: port('runtime.instances.probe'),
      runtimeProbe: port('runtime.probe'),
      runtimeInstall: port('runtime.install'),
      computerUseHotkeyStatus: port('computerUse.hotkey.status'),
      sandboxStatus: port('sandbox.status'),
      sandboxHooksList: port('sandbox.hooks.list'),
      computerUsePolicyGet: port('computerUse.policy.get'),
      computerUsePolicyUpdate: port('computerUse.policy.update'),
      computerUsePreflight: port('computerUse.preflight'),
      computerUseEmergencyStop: port('computerUse.emergencyStop'),
      computerUseActionExecute: port('computerUse.action.execute'),
      runtimePoolStatus: port('runtime.poolStatus'),
      runtimePoolRelease: port('runtime.poolRelease'),
      remoteAccessStatus: port('remoteAccess.status'),
      remoteAccessSetConfig: port('remoteAccess.setConfig'),
      remoteAccessCreatePairing: port('remoteAccess.createPairing'),
      remoteAccessConfirmPairing: port('remoteAccess.confirmPairing'),
      remoteAccessListDevices: port('remoteAccess.listDevices'),
      remoteAccessRevokeDevice: port('remoteAccess.revokeDevice'),
    },
    usage: {
      snapshot: port('usage.snapshot'),
      stats: port('usage.stats'),
      daily: port('usage.daily'),
      day: port('usage.day'),
      cacheHitRate: port('usage.cacheHitRate'),
    },
  });
  const handlers = new Map();
  const owners = [];
  for (const descriptor of registrations) {
    owners.push(descriptor.owner);
    descriptor.register({
      handle(channel, listener) {
        assert.equal(handlers.has(channel), false, `duplicate handle: ${channel}`);
        handlers.set(channel, listener);
      },
    });
  }
  return { calls, handlers, owners };
}

const CONVERSATION_CHANNELS = [
  'conversations:add-usage',
  'conversations:append-message',
  'conversations:archive',
  'conversations:auto-archive',
  'conversations:create',
  'conversations:delete',
  'conversations:get',
  'conversations:list',
  'conversations:pin',
  'conversations:reorder-pinned',
  'conversations:replace-messages',
  'conversations:restore',
  'conversations:search',
  'conversations:unpin',
  'conversations:update-last-message',
  'conversations:update-mode',
  'conversations:update-fast-mode',
  'conversations:update-preferred-execution-isolation',
  'conversations:update-model-effort',
  'conversations:update-title',
];

test('data owners register the catalogued invoke channels', () => {
  const { handlers, owners } = createHarness();
  assert.deepEqual(owners, [
    'conversations-ipc',
    'prompt-snapshots-ipc',
    'prompt-context-epochs-ipc',
    'computer-use-ipc',
    'sandbox-ipc',
    'runtime-ipc',
    'daemon-remote-access-ipc',
    'usage-ipc',
  ]);
  assert.deepEqual([...handlers.keys()].sort(), [
    ...CONVERSATION_CHANNELS,
    'computer-use:action:execute',
    'computer-use:emergency-stop',
    'computer-use:hotkey:status',
    'computer-use:policy:get',
    'computer-use:policy:update',
    'computer-use:preflight',
    'prompt-context-epochs:chain',
    'prompt-context-epochs:events',
    'prompt-context-epochs:list',
    'prompt-snapshots:get',
    'prompt-snapshots:list',
    'sandbox:status',
    'sandbox:hooks:list',
    'runtime:list',
    'runtime:manifests:list',
    'runtime:instances:list',
    'runtime:instances:upsert',
    'runtime:instances:delete',
    'runtime:instances:set-default',
    'runtime:instances:probe',
    'runtime:probe',
    'runtime:install',
    'runtime:pool:status',
    'runtime:pool:release',
    'daemon-remote-access:status',
    'daemon-remote-access:set-config',
    'daemon-remote-access:create-pairing',
    'daemon-remote-access:confirm-pairing',
    'daemon-remote-access:list-devices',
    'daemon-remote-access:revoke-device',
    'usage:snapshot',
    'usage:daily',
    'usage:day',
    'usage:stats',
    'usage:cache-hit-rate',
  ].sort());
});

test('conversation handlers pass payloads and defaults without transport logic', () => {
  const { calls, handlers } = createHarness();
  const payload = { id: 'conv-1' };

  assert.equal(handlers.get('conversations:list')({}, undefined), 'conversations.list');
  for (const channel of CONVERSATION_CHANNELS.filter((name) => name !== 'conversations:list')) {
    assert.equal(handlers.get(channel)({}, payload), `conversations.${({
      'conversations:add-usage': 'addUsage',
      'conversations:append-message': 'appendMessage',
      'conversations:archive': 'archive',
      'conversations:auto-archive': 'autoArchive',
      'conversations:create': 'create',
      'conversations:delete': 'remove',
      'conversations:get': 'get',
      'conversations:pin': 'pin',
      'conversations:reorder-pinned': 'reorderPinned',
      'conversations:replace-messages': 'replaceMessages',
      'conversations:restore': 'restore',
      'conversations:search': 'search',
      'conversations:unpin': 'unpin',
      'conversations:update-last-message': 'updateLastMessage',
      'conversations:update-mode': 'updateMode',
      'conversations:update-fast-mode': 'updateFastMode',
      'conversations:update-preferred-execution-isolation': 'updatePreferredExecutionIsolation',
      'conversations:update-model-effort': 'updateModelEffort',
      'conversations:update-title': 'updateTitle',
    })[channel]}`);
  }
  assert.deepEqual(calls[0], ['conversations.list', {}]);
  assert.deepEqual(calls.at(-1), ['conversations.updateTitle', payload]);
});

test('prompt and usage handlers preserve legacy parameter projection', () => {
  const { calls, handlers } = createHarness();

  assert.equal(handlers.get('prompt-snapshots:list')({}, { limit: 5, ignored: true }), 'prompt.list');
  assert.equal(handlers.get('prompt-snapshots:get')({}, { id: 'snapshot' }), 'prompt.get');
  assert.equal(handlers.get('prompt-context-epochs:list')({}, { limit: 7 }), 'prompt.listContextEpochs');
  assert.equal(handlers.get('prompt-context-epochs:events')({}, {
    limit: 8,
    conversationId: 'conv',
    contextEpochId: 'epoch',
  }), 'prompt.listContextEpochEvents');
  assert.equal(handlers.get('prompt-context-epochs:chain')({}, {}), 'prompt.getContextEpochChain');
  assert.equal(handlers.get('usage:stats')({}), 'usage.stats');
  assert.equal(handlers.get('usage:daily')({}, undefined), 'usage.daily');
  assert.equal(handlers.get('usage:day')({}, { date: '2026-07-19', ignored: true }), 'usage.day');
  assert.equal(handlers.get('usage:cache-hit-rate')({}), 'usage.cacheHitRate');

  assert.deepEqual(calls, [
    ['prompt.list', { limit: 5 }],
    ['prompt.get', 'snapshot'],
    ['prompt.listContextEpochs', { limit: 7 }],
    ['prompt.listContextEpochEvents', {
      limit: 8,
      conversationId: 'conv',
      contextEpochId: 'epoch',
    }],
    ['prompt.getContextEpochChain', {
      conversationId: null,
      contextEpochId: null,
      limit: undefined,
    }],
    ['usage.stats'],
    ['usage.daily', { range: undefined }],
    ['usage.day', { date: '2026-07-19' }],
    ['usage.cacheHitRate'],
  ]);
});

test('instance mutations forward their CAS revision intact to Core', () => {
  const { calls, handlers } = createHarness();
  const params = { instanceId: 'opencode-work', expectedRevision: 9 };
  handlers.get('runtime:instances:delete')({}, params);
  handlers.get('runtime:instances:set-default')({}, params);
  assert.deepEqual(calls, [['runtime.instances.delete', params], ['runtime.instances.setDefault', params]]);
});

test('Computer Use routes explicit controls through Core', () => {
  const { calls, handlers } = createHarness();
  const update = { expectedRevision: 0, policy: { enabled: false, allowed_apps: [], bot_apps: {} } };
  const action = { callId: 'call-1', input: { targetRef: 'selected-window', delivery: 'background', action: { action: 'inspect_tree' } } };
  handlers.get('computer-use:hotkey:status')();
  handlers.get('computer-use:policy:get')();
  handlers.get('computer-use:policy:update')({}, update);
  handlers.get('computer-use:preflight')();
  handlers.get('computer-use:action:execute')({}, action);
  handlers.get('computer-use:emergency-stop')();
  assert.deepEqual(calls, [
    ['computerUse.hotkey.status'],
    ['computerUse.policy.get'],
    ['computerUse.policy.update', update],
    ['computerUse.preflight'],
    ['computerUse.action.execute', action],
    ['computerUse.emergencyStop'],
  ]);
});

test('daemon remote access only forwards calls to the local Core bridge', () => {
  const { calls, handlers } = createHarness();
  const config = { expectedRevision: 4, enabled: true };
  const confirmation = { confirmationId: 'confirmation', fingerprint: '012345' };
  const device = { deviceId: 'device' };
  assert.equal(handlers.get('daemon-remote-access:status')({}), 'remoteAccess.status');
  assert.equal(handlers.get('daemon-remote-access:set-config')({}, config), 'remoteAccess.setConfig');
  assert.equal(handlers.get('daemon-remote-access:create-pairing')({}), 'remoteAccess.createPairing');
  assert.equal(handlers.get('daemon-remote-access:confirm-pairing')({}, confirmation), 'remoteAccess.confirmPairing');
  assert.equal(handlers.get('daemon-remote-access:list-devices')({}), 'remoteAccess.listDevices');
  assert.equal(handlers.get('daemon-remote-access:revoke-device')({}, device), 'remoteAccess.revokeDevice');
  assert.deepEqual(calls.map(([, ...args]) => args), [[], [config], [], [confirmation], [], [device]]);
});

test('sandbox reads are routed without a renderer-supplied permission tier', () => {
  const { calls, handlers } = createHarness();
  handlers.get('sandbox:status')({}, { permissionTier: 'full_access' });
  handlers.get('sandbox:hooks:list')();
  assert.deepEqual(calls, [['sandbox.status'], ['sandbox.hooks.list']]);
});
