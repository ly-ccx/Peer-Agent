import assert from 'node:assert/strict';
import test from 'node:test';
import type { RoutingRuntimeOption } from '@peer-agent/protocol';
import { routingPickerDirectory, routingPickerEfforts, routingPickerSelection } from './routingTargetPickerState.ts';

const [peer, codex] = [{
  instanceId: 'local:peer', manifestId: 'peer', displayName: 'Peer Core', kind: 'peer',
  ready: true, subtitle: 'Built in',
  models: [{ id: 'peer-vision', label: 'Vision', providerName: 'DeepSeek', family: 'deepseek', supportsVision: true }],
}, {
  instanceId: 'codex-default', manifestId: 'codex', displayName: 'Codex CLI', kind: 'codex',
  ready: true, subtitle: 'Ready', models: [
    { id: 'gpt-5.4', label: 'GPT 5.4', family: 'openai', supportsVision: true, reasoningEffortLevels: ['high', 'xhigh'] },
    { id: 'text', label: 'Text', family: 'openai', supportsVision: false },
  ],
}] satisfies readonly RoutingRuntimeOption[];

test('picker search matches engine, model and provider and applies Peer-only and vision restrictions', () => {
  const catalog = [peer, codex];
  assert.deepEqual(routingPickerDirectory(catalog, 'deepseek', false, false).map(row => row.instanceId), ['local:peer']);
  assert.deepEqual(routingPickerDirectory(catalog, 'gpt', false, false).map(row => row.instanceId), ['codex-default']);
  assert.deepEqual(routingPickerDirectory(catalog, 'codex', true, false), []);
  assert.deepEqual(routingPickerDirectory(catalog, 'codex', false, true)[0]?.models.map(model => model.id), ['gpt-5.4']);
});

test('effort confirmation keeps compatible values only for the same engine and model', () => {
  const model = codex.models[0]!;
  assert.deepEqual(routingPickerSelection(codex, model, { runtimeId: codex.instanceId, modelId: model.id, reasoningEffort: 'xhigh' }),
    { confirm: true, target: { runtimeId: codex.instanceId, modelId: model.id, reasoningEffort: 'xhigh' } });
  assert.deepEqual(routingPickerSelection(codex, model, { modelId: model.id, reasoningEffort: 'xhigh' }),
    { confirm: true, target: { runtimeId: codex.instanceId, modelId: model.id } });
  assert.equal(routingPickerSelection(peer, peer.models[0]!).confirm, false);
});

test('effort choices keep every declared factory level', () => {
  const model = peer.models[0]!;
  assert.deepEqual(routingPickerEfforts({ ...model, reasoningEffortLevels: ['xhigh', 'default', 'off', 'high', 'low', 'default', 'max'] }),
    [null, 'off', 'low', 'default', 'high', 'xhigh', 'max']);
  assert.deepEqual(routingPickerEfforts({ ...model, reasoningEffortLevels: ['xhigh', 'default', 'high', 'medium', 'low'] }),
    [null, 'low', 'medium', 'high', 'xhigh']);
  assert.deepEqual(routingPickerEfforts({ ...model, reasoningEffortLevels: ['ultra', 'default', 'medium'] }),
    [null, 'medium', 'ultra']);
  assert.deepEqual(routingPickerEfforts({ ...model, reasoningEffortLevels: ['ultra', 'high', 'none', 'minimal'] }),
    [null, 'none', 'minimal', 'high', 'ultra']);
  assert.deepEqual(routingPickerEfforts(model), []);
});
