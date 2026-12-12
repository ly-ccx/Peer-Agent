import assert from 'node:assert/strict';
import test from 'node:test';
import {
  clearRoutingRuntimeProbeCache,
  readRoutingRuntimeDirectory,
  recordRoutingRuntimeProbes,
} from './routing-runtime-directory.mjs';

function createCoreStub({ revision = 3, instances, discoveredInstances = [] } = {}) {
  let probeCalls = 0;
  const core = {
    isAvailable: () => true,
    runtimeInstancesList: async () => ({
      revision,
      instances: instances ?? [
        { instanceId: 'peer-native', manifestId: 'peer', displayName: 'Peer Core', enabled: true },
        { instanceId: 'codex-default', manifestId: 'codex', displayName: 'Codex CLI', enabled: true },
        { instanceId: 'claude-disabled', manifestId: 'claude_code', displayName: 'Claude Code', enabled: false },
      ],
      discoveredInstances,
    }),
    runtimeManifestsList: async () => ({
      manifests: [
        {
          id: 'peer',
          transport: 'peer_native',
          shortDescription: 'Built-in Peer engine',
          capabilities: { workerEpisode: true, directChat: true },
        },
        {
          id: 'codex',
          transport: 'codex_app_server',
          shortDescription: 'OpenAI Codex CLI',
          capabilities: { workerEpisode: true, directChat: true },
        },
        {
          id: 'claude_code',
          transport: 'claude_stream_json',
          shortDescription: 'Anthropic Claude Code CLI',
          capabilities: { workerEpisode: true, directChat: false },
        },
      ],
    }),
    runtimeInstancesProbe: async () => {
      probeCalls += 1;
      return new Promise(() => {});
    },
    get probeCalls() {
      return probeCalls;
    },
  };
  return core;
}

test('readRoutingRuntimeDirectory returns immediately without awaiting cold runtimeInstancesProbe', async () => {
  const core = createCoreStub();
  const rows = await readRoutingRuntimeDirectory(core);

  assert.equal(core.probeCalls, 0);
  const codex = rows.find((row) => row.instanceId === 'codex-default');
  assert.ok(codex);
  assert.equal(codex.ready, false);
  assert.equal(codex.probing, true);
  assert.equal(codex.subtitle, 'OpenAI Codex CLI');
  assert.deepEqual(codex.models.map((m) => m.id), ['default']);

  const claude = rows.find((row) => row.instanceId === 'claude-disabled');
  assert.ok(claude);
  assert.equal(claude.ready, false);
  assert.equal(claude.probing, false);

  const peer = rows.find((row) => row.kind === 'peer');
  assert.ok(peer);
  assert.equal(peer.probing, false);
});

test('readRoutingRuntimeDirectory reuses cached same-revision probes and ignores stale revisions', async () => {
  let revision = 5;
  const core = createCoreStub({ revision });
  core.runtimeInstancesList = async () => ({
    revision,
    instances: [
      { instanceId: 'codex-default', manifestId: 'codex', displayName: 'Codex CLI', enabled: true },
    ],
    discoveredInstances: [],
  });

  recordRoutingRuntimeProbes(core, {
    revision: 5,
    probes: [{
      instanceId: 'codex-default',
      admitted: true,
      version: 'codex 0.42.0',
      routingModels: [{
        id: 'gpt-5.4',
        label: 'GPT 5.4',
        family: 'openai',
        supportsVision: true,
        reasoningEffortLevels: ['medium', 'high', 'xhigh'],
      }],
    }],
  });

  const warm = await readRoutingRuntimeDirectory(core);
  assert.equal(core.probeCalls, 0);
  assert.equal(warm.length, 1);
  assert.equal(warm[0].ready, true);
  assert.equal(warm[0].probing, false);
  assert.equal(warm[0].subtitle, 'codex 0.42.0');
  assert.deepEqual(warm[0].models.map((m) => m.id), ['default', 'gpt-5.4']);

  revision = 6;
  const stale = await readRoutingRuntimeDirectory(core);
  assert.equal(stale[0].ready, false);
  assert.equal(stale[0].probing, true);
  assert.deepEqual(stale[0].models.map((m) => m.id), ['default']);

  clearRoutingRuntimeProbeCache(core);
});

test('same revision fully replaces eleven rows, failed probe retains display only', async () => {
  const core = createCoreStub();
  const record = models => recordRoutingRuntimeProbes(core, { revision:3, probes:[{instanceId:'codex-default',admitted:!!models,capabilities:models?{models}:null}] });
  record(Array.from({length:11},(_,i)=>'old-'+i));
  const ids = ['gpt-6.3-astra',...Array.from({length:8},(_,i)=>'new-'+i)];
  record(ids);
  const get = async () => (await readRoutingRuntimeDirectory(core)).find(r=>r.instanceId==='codex-default');
  assert.deepEqual((await get()).models.map(m=>m.id),['default',...ids]);
  record(null);
  assert.equal((await get()).ready,false);
  assert.deepEqual((await get()).models.map(m=>m.id),['default',...ids]);
});
