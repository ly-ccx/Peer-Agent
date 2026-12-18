import assert from 'node:assert/strict';
import test from 'node:test';
import { createSettingsIpcRegistrations } from './register-settings-ipc.mjs';

function createServices(calls) {
  return {
    settings: {
      get: async () => ({ appearance: 'dark', locale: 'zh-CN', extra: 'persisted' }),
      getSyncMirror: () => ({ appearance: 'dark', locale: 'zh-CN', shortcuts: {} }),
      update: async (payload) => {
        calls.push(['settings:update', payload]);
        return { ...payload, updated: true };
      },
      exportSettings: async () => ({ canceled: false, exported: ['settings.json'] }),
      importSettings: async () => ({ canceled: false, imported: ['settings.json'] }),
      getDeveloperSettings: async () => ({ trace: false }),
      updateDeveloperSettings: async (payload) => ({ ...payload, updated: true }),
      resetDeveloperSettings: async () => ({}),
      diagnostics: async () => ({ isDev: true }),
      updateLocale: async (payload) => ({ locale: payload.locale }),
    },
    modelRouting: {
      get: async () => {
        calls.push(['model-routing:get']);
        return { routing: {}, providers: [], singleModel: true };
      },
      update: async (payload) => {
        calls.push(['model-routing:update', payload]);
        return { routing: payload, providers: [], singleModel: false };
      },
      preview: async () => {
        calls.push(['model-routing:preview']);
        return { routing: {}, providers: [], singleModel: true, resolutions: [] };
      },
    },
    permissions: {
      approve: (payload) => {
        calls.push(['approve', payload]);
        return { granted: true, toolCallId: payload.toolCallId };
      },
      deny: (payload) => {
        calls.push(['deny', payload]);
        return { granted: false, toolCallId: payload.toolCallId };
      },
    },
  };
}

function registerAll(registrations) {
  const handlers = new Map();
  const listeners = new Map();
  const owners = [];
  for (const descriptor of registrations) {
    owners.push(descriptor.owner);
    descriptor.register({
      handle(channel, listener) {
        assert.equal(handlers.has(channel), false, `duplicate handle: ${channel}`);
        handlers.set(channel, listener);
      },
      on(channel, listener) {
        assert.equal(listeners.has(channel), false, `duplicate listener: ${channel}`);
        listeners.set(channel, listener);
      },
    });
  }
  return { handlers, listeners, owners };
}

test('settings registrations expose exact owners and channel transport types', () => {
  const registrations = createSettingsIpcRegistrations(createServices([]));
  const { handlers, listeners, owners } = registerAll(registrations);

  assert.deepEqual(owners, [
    'settings-ipc',
    'model-routing-ipc',
    'developer-settings-ipc',
    'locale-ipc',
    'permission-ipc',
  ]);
  assert.deepEqual([...handlers.keys()].sort(), [
    'developer-settings:diagnostics',
    'developer-settings:get',
    'developer-settings:reset',
    'developer-settings:update',
    'locale:set',
    'model-routing:get',
    'model-routing:preview',
    'model-routing:update',
    'permission:approve',
    'permission:deny',
    'settings:export',
    'settings:get',
    'settings:import',
    'settings:update',
  ]);
  assert.deepEqual([...listeners.keys()], ['settings:get-sync']);
});

test('settings:get-sync returns strict 3-field mirror and async channels forward to Rust RPC', async () => {
  const calls = [];
  const { handlers, listeners } = registerAll(
    createSettingsIpcRegistrations(createServices(calls)),
  );

  const syncEvent = {};
  listeners.get('settings:get-sync')(syncEvent);
  assert.deepEqual(syncEvent.returnValue, { appearance: 'dark', locale: 'zh-CN', shortcuts: {} });
  assert.deepEqual(Object.keys(syncEvent.returnValue).sort(), ['appearance', 'locale', 'shortcuts']);

  assert.deepEqual(await handlers.get('settings:update')({}, { appearance: 'light' }), {
    appearance: 'light',
    updated: true,
  });
  assert.deepEqual(await handlers.get('developer-settings:update')({}, { trace: true }), {
    trace: true,
    updated: true,
  });
  assert.deepEqual(await handlers.get('locale:set')({}, { locale: 'en-US' }), {
    locale: 'en-US',
  });
  assert.deepEqual(await handlers.get('model-routing:get')({}), {
    routing: {},
    providers: [],
    singleModel: true,
  });
  assert.deepEqual(await handlers.get('model-routing:update')({}, { verifierPreferDifferentFamily: false }), {
    routing: { verifierPreferDifferentFamily: false },
    providers: [],
    singleModel: false,
  });
  assert.deepEqual(await handlers.get('model-routing:preview')({}), {
    routing: {},
    providers: [],
    singleModel: true,
    resolutions: [],
  });
  assert.deepEqual(await handlers.get('permission:approve')({}, { toolCallId: 'call-1' }), {
    granted: true,
    toolCallId: 'call-1',
  });
  assert.deepEqual(await handlers.get('permission:deny')({}, { toolCallId: 'call-2' }), {
    granted: false,
    toolCallId: 'call-2',
  });
  assert.deepEqual(calls, [
    ['settings:update', { appearance: 'light' }],
    ['model-routing:get'],
    ['model-routing:update', { verifierPreferDifferentFamily: false }],
    ['model-routing:preview'],
    ['approve', { toolCallId: 'call-1' }],
    ['deny', { toolCallId: 'call-2' }],
  ]);
});
