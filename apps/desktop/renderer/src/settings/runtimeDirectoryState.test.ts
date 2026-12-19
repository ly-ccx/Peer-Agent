import assert from 'node:assert/strict';
import test from 'node:test';
import type { RuntimeInstanceConfig, RuntimeInstanceList, RuntimeInstanceProbeResult, RuntimeInstanceSettings, RuntimeManifest } from '@peer-agent/protocol';
import { loadManifestCatalog } from '../../../../../packages/runtime-manifest/src/index.ts';
import { normalizeProjectInputRuntimeOverride } from '@peer-agent/protocol';
import { acceptRuntimeProbes, bindingForRuntime, findRuntime, newRuntimeInstance, runtimeDirectoryEntries, runtimeSelectable } from './runtimeDirectoryState.ts';

const catalog = loadManifestCatalog();
const openCode = catalog.find(manifest => manifest.id === 'opencode')!;
const builtin = catalog.find(manifest => manifest.id === 'peer')!;
const synthetic: RuntimeManifest = {
  ...openCode, id: 'synthetic_acp', displayName: 'Synthetic ACP',
  discovery: { ...openCode.discovery, binaryNames: ['synthetic-agent'] },
};
function instance(settings: RuntimeInstanceSettings): RuntimeInstanceConfig {
  return { ...settings, builtin: settings.manifestId === 'peer',
    launchArgs: [], idleReleaseMinutes: 60, createdAt: '', updatedAt: '' };
}
const initial: RuntimeInstanceList = {
  schemaVersion: 1, revision: 1, defaultInstanceId: 'peer-builtin',
  instances: [instance(newRuntimeInstance(builtin))], discoveredInstances: [],
};
const observed = (instanceId: string, admitted: boolean): RuntimeInstanceProbeResult => ({
  kind: 'acp', instanceId, manifestId: synthetic.id, transport: 'acp_stdio',
  version: '2.4.5', protocol: 'acp_stdio', admitted, admissionBlockers: [], capabilities: null,
  admissionCode: admitted ? null : 'runtime_acp_policy_unverified', diagnostic: null, installationPath: '/local/synthetic-agent',
});

test('a new manifest projects its own catalog row and schema defaults, including an unconfigured executable', () => {
  const [, row] = runtimeDirectoryEntries([builtin, synthetic], initial, {});
  assert.equal(row.source, 'catalog');
  assert.equal(row.instance.manifestId, synthetic.id);
  assert.equal(row.instance.displayName, synthetic.displayName);
  assert.equal(row.instance.idleReleaseMinutes, 60);
  assert.deepEqual(row.manifest.settingsSchema, synthetic.settingsSchema);
  assert.equal(runtimeSelectable(row), false);
});

test('selection keeps independent instances and round-trips the exact ACP identity in composer recovery', () => {
  const primary = instance(newRuntimeInstance(synthetic));
  const clone = instance({ ...newRuntimeInstance(synthetic, 'synthetic-work'), configDir: '/accounts/work' });
  const snapshot = { ...initial, defaultInstanceId: clone.instanceId, instances: [...initial.instances, primary, clone] };
  const entries = runtimeDirectoryEntries([builtin, synthetic], snapshot, {
    [primary.instanceId]: observed(primary.instanceId, false), [clone.instanceId]: observed(clone.instanceId, true),
  });
  assert.equal(runtimeSelectable(entries[1]), false);
  assert.equal(runtimeSelectable(entries[2]), true);
  const binding = bindingForRuntime(entries[2]);
  assert.deepEqual(normalizeProjectInputRuntimeOverride(binding), { kind: 'acp', instanceId: clone.instanceId, acpProductId: synthetic.id });
  assert.equal(findRuntime(entries, undefined, snapshot.defaultInstanceId)?.instance.configDir, '/accounts/work');
  assert.equal(findRuntime(entries, { ...binding, instanceId: 'deleted-account' }, 'peer-builtin'), undefined);
  assert.throws(() => normalizeProjectInputRuntimeOverride({ ...binding, instanceId: 'synthetic--work' }));
});

test('late probe results cannot admit a configuration at a different CAS revision', () => {
  const previous = {};
  const probes = [observed('synthetic-acp-default', true)];
  assert.equal(acceptRuntimeProbes(2, previous, { revision: 1, probes }), previous);
  assert.deepEqual(acceptRuntimeProbes(2, previous, { revision: 2, probes }), { 'synthetic-acp-default': probes[0] });
});

test('successful catalogs replace, failures keep previous models but deny admission', () => {
  const apply = (previous: Record<string,RuntimeInstanceProbeResult>, models?: string[]) => acceptRuntimeProbes(2, previous, {revision:2,
    probes:[{...observed('codex',!!models),capabilities: models ? {models,efforts:[]} as unknown as RuntimeInstanceProbeResult['capabilities'] : null}]});
  const old = apply({},Array.from({length:11},(_,i)=>'old-'+i));
  const ids = ['gpt-6.3-astra',...Array.from({length:8},(_,i)=>'new-'+i)];
  const next = apply(old,ids);
  assert.deepEqual(next.codex.capabilities?.models,ids);
  const failed = apply(next);
  assert.equal(failed.codex.admitted,false);
  assert.deepEqual(failed.codex.capabilities?.models,ids);
  assert.deepEqual(apply(failed,[]).codex.capabilities?.models,[]);
});
