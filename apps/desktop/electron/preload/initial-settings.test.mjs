import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';

const source = readFileSync(new URL('./preload.source.cjs', import.meta.url), 'utf8');
for (const href of [undefined, '', 'about:blank', 'file:///test/index.html', 'http://localhost:5173/']) {
  test(`initial settings request for ${String(href)}`, () => {
    const calls = [];
    let exposed;
    vm.runInNewContext(source, {
      location: href === undefined ? undefined : { href },
      require: () => ({
        contextBridge: { exposeInMainWorld: (_key, api) => { exposed = api; } },
        ipcRenderer: { sendSync: (channel) => { calls.push(channel); return { language: 'en' }; } },
      }),
    });
    const realPage = Boolean(href && href !== 'about:blank');
    assert.equal(calls.length, realPage ? 1 : 0);
    assert.equal(exposed.initialSettings.language, realPage ? 'en' : undefined);
    if (realPage) assert.equal(calls[0], 'settings:get-sync');
  });
}

test('fresh getSettings uses the async settings transport', async () => {
  const calls = [];
  let shell = 'bots', exposed;
  vm.runInNewContext(source, {
    location: { href: 'file:///test/index.html' },
    require: () => ({
      contextBridge: { exposeInMainWorld: (_key, api) => { exposed = api; } },
      ipcRenderer: {
        sendSync: channel => { calls.push(channel); return { projectAgent: { shell } }; },
        invoke: async channel => { calls.push(channel); return { projectAgent: { shell } }; },
      },
    }),
  });
  assert.equal((await exposed.getSettings()).projectAgent.shell, 'bots');
  shell = 'classic';
  const refreshed = exposed.getSettings();
  assert.equal(typeof refreshed.then, 'function');
  assert.equal((await refreshed).projectAgent.shell, 'classic');
  assert.deepEqual(calls, ['settings:get-sync', 'settings:get', 'settings:get']);
});

test('generated preload forwards runtime bindings, one-turn overrides, explicit probes and usage filters', async () => {
  const calls = [];
  let api;
  vm.runInNewContext(readFileSync(new URL('./preload.cjs', import.meta.url), 'utf8'), {
    require: () => ({
      contextBridge: { exposeInMainWorld: (_key, value) => { api = value; } },
      ipcRenderer: { invoke: async (...args) => { calls.push(args); return 'receipt'; } },
    }),
  });
  const binding = { kind: 'codex', instanceId: 'codex-work', model: 'engine-model', effort: 'high' };
  const query = { window: '30d', timezone: 'America/New_York', includeDaily: true, localLogs: ['codex'], filters: { botId: 'local' } };
  const cases = [
    ['runtimeList', 'runtime:list'],
    ['runtimeManifestsList', 'runtime:manifests:list'],
    ['runtimeInstancesList', 'runtime:instances:list'],
    ['runtimeInstancesUpsert', 'runtime:instances:upsert', { instance: { instanceId: 'codex-work' }, expectedRevision: 2 }],
    ['runtimeInstancesDelete', 'runtime:instances:delete', { instanceId: 'codex-work', expectedRevision: 2 }],
    ['runtimeInstancesSetDefault', 'runtime:instances:set-default', { instanceId: 'codex-work', expectedRevision: 2 }],
    ['runtimeInstancesProbe', 'runtime:instances:probe', { all: true }],
    ['runtimeProbe', 'runtime:probe', { kind: 'codex' }],
    ['runtimeInstall', 'runtime:install', { manifestId: 'antigravity_acp' }],
    ['runtimePoolStatus', 'runtime:pool:status'],
    ['runtimePoolRelease', 'runtime:pool:release', { instanceId: 'opencode-default' }],
    ['usageGetSnapshot', 'usage:snapshot', query],
    ['projectAgentUpdateProfile', 'project-agent:update-profile', { workspaceId: 'local', runtimeBinding: binding }],
    ['projectAgentUpdateProfile', 'project-agent:update-profile', { workspaceId: 'local', runtimeBinding: null }],
    ['projectAgentSubmitInput', 'project-agent:submit-input', { workspaceId: 'local', inputId: 'a', runtimeOverride: binding }],
    ['projectAgentSubmitInput', 'project-agent:submit-input', { workspaceId: 'local', inputId: 'b' }],
  ];
  for (const [method, , ...args] of cases) assert.equal(await api[method](...args), 'receipt');
  assert.deepEqual(calls, cases.map(([, ...args]) => args));
});
