import { modelReasoningLevels, PEER_ROUTING_RUNTIME } from '@peer-agent/protocol';

const kinds = {
  peer_native: 'peer',
  codex_app_server: 'codex',
  claude_stream_json: 'claude_code',
  acp_stdio: 'acp',
};

export async function readRoutingRuntimeDirectory(core) {
  if (!core.isAvailable()) return [];
  const [directory, manifests, observations] = await Promise.all([
    core.runtimeInstancesList(),
    core.runtimeManifestsList(),
    core.runtimeInstancesProbe({ all: true }),
  ]);
  const definitions = new Map(manifests.manifests.map((manifest) => [manifest.id, manifest]));
  const probes = new Map(observations.probes.map((probe) => [probe.instanceId, probe]));
  return [...directory.instances, ...directory.discoveredInstances].flatMap((settings) => {
    const manifest = definitions.get(settings.manifestId);
    if (!manifest) return [];
    const kind = kinds[manifest.transport];
    const probe = directory.revision === observations.revision ? probes.get(settings.instanceId) : null;
    const capabilities = probe?.capabilities;
    const family = kind === 'codex' ? 'openai' : kind === 'claude_code' ? 'anthropic' : manifest.id;
    const models = (probe?.routingModels?.length ? probe.routingModels : (capabilities?.models ?? [])
      .map((id) => ({ id, label: id, family, supportsVision: false, reasoningEffortLevels: capabilities.efforts })))
      .map((row) => ({ ...row, reasoningEffortLevels: modelReasoningLevels(row) }));
    const engineDefault = { id: 'default', label: 'Engine default', family, supportsVision: false };
    return [{
      instanceId: kind === 'peer' ? PEER_ROUTING_RUNTIME : settings.instanceId,
      manifestId: manifest.id,
      displayName: settings.displayName,
      kind,
      ready: settings.enabled && probe?.admitted === true,
      subtitle: probe?.version ?? manifest.shortDescription,
      supportsWorker: manifest.capabilities.workerEpisode,
      supportsDirect: manifest.capabilities.directChat,
      models: kind === 'peer' ? [] : [engineDefault, ...models.filter((model) => model.id !== 'default')],
    }];
  });
}
