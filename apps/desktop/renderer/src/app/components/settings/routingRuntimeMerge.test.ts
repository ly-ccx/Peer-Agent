import assert from 'node:assert/strict';
import test from 'node:test';
import { PEER_ROUTING_RUNTIME, type RoutingRuntimeOption, type RuntimeInstanceProbeResult } from '@peer-agent/protocol';
import { mergeRoutingRuntimes } from './routingRuntimeMerge.ts';

const baseRuntimes: readonly (RoutingRuntimeOption & { probing?: boolean })[] = [
  {
    instanceId: PEER_ROUTING_RUNTIME,
    manifestId: 'peer',
    displayName: 'Peer Core',
    kind: 'peer',
    ready: true,
    subtitle: 'Peer',
    models: [{ id: 'deepseek-chat', label: 'DeepSeek Chat', family: 'deepseek', supportsVision: false }],
  },
  {
    instanceId: 'codex-default',
    manifestId: 'codex',
    displayName: 'Codex CLI',
    kind: 'codex',
    ready: false,
    probing: true,
    subtitle: 'OpenAI Codex CLI',
    models: [{ id: 'default', label: 'Engine default', family: 'openai', supportsVision: false }],
  },
];

test('mergeRoutingRuntimes keeps unprobed external engines flagged as probing until probe arrives', () => {
  const before = mergeRoutingRuntimes(baseRuntimes, {}, new Set(['codex-default']));
  assert.equal(before.probingIds.has('codex-default'), true);
  assert.equal(before.probingIds.has(PEER_ROUTING_RUNTIME), false);
  assert.equal(before.runtimes[1]?.ready, false);
  assert.deepEqual(before.runtimes[1]?.models.map((m) => m.id), ['default']);
  assert.equal(before.probeSignature, '');
});

test('mergeRoutingRuntimes enriches external engines when background probes resolve without altering Peer Core', () => {
  const probe: RuntimeInstanceProbeResult = {
    instanceId: 'codex-default',
    manifestId: 'codex',
    kind: 'codex',
    transport: 'codex_app_server',
    installationPath: '/usr/local/bin/codex',
    admitted: true,
    admissionCode: null,
    admissionBlockers: [],
    version: 'codex 0.42.0',
    protocol: 'app-server',
    capabilities: null,
    diagnostic: null,
    routingModels: [
      {
        id: 'gpt-5.4',
        label: 'GPT 5.4',
        family: 'openai',
        supportsVision: true,
        reasoningEffortLevels: ['medium', 'high', 'xhigh'],
      },
    ],
  };

  const after = mergeRoutingRuntimes(baseRuntimes, { 'codex-default': probe }, new Set());
  assert.equal(after.probingIds.size, 0);
  assert.equal(after.runtimes[0], baseRuntimes[0]);
  assert.equal(after.runtimes[1]?.ready, true);
  assert.equal(after.runtimes[1]?.subtitle, 'codex 0.42.0');
  assert.deepEqual(after.runtimes[1]?.models.map((m) => m.id), ['default', 'gpt-5.4']);
  const swapped = { ...probe, routingModels: [{ ...probe.routingModels![0]!, id: 'gpt-6.3-astra' }] };
  assert.notEqual(after.probeSignature, mergeRoutingRuntimes(baseRuntimes, { 'codex-default': swapped }, new Set()).probeSignature);
  assert.ok(after.probeSignature.includes('codex-default:1:1:codex 0.42.0'));
});
