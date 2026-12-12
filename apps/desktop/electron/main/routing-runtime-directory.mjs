import { modelReasoningLevels, PEER_ROUTING_RUNTIME } from '@peer-agent/protocol';

const kinds = {
  peer_native: 'peer',
  codex_app_server: 'codex',
  claude_stream_json: 'claude_code',
  acp_stdio: 'acp',
};

const probeCache = new WeakMap();

export function recordRoutingRuntimeProbes(core, observations) {
  if (!core || !observations || !Array.isArray(observations.probes)) return observations;
  const revision = observations.revision;
  const existing = probeCache.get(core);
  if (existing && revision < existing.revision) return observations;
  const probes = existing && existing.revision === revision
    ? new Map(existing.probes)
    : new Map();
  for (const probe of observations.probes) {
    if (!probe?.instanceId) continue;
    const prior = probes.get(probe.instanceId);
    probes.set(probe.instanceId, !probe.admitted && prior?.capabilities && !probe.capabilities?.models?.length
      ? { ...probe, capabilities: prior.capabilities, routingModels: prior.routingModels } : probe);
  }
  probeCache.set(core, { revision, probes });
  return observations;
}

export function markRoutingProbeFailure(core, params) {
  const cached = probeCache.get(core);
  if (!cached) return;
  for (const [id, row] of cached.probes) {
    if (params?.all || id === params?.instanceId) {
      cached.probes.set(id, { ...row, admitted: false, diagnostic: 'runtime_probe_unavailable' });
    }
  }
}

export function clearRoutingRuntimeProbeCache(core) {
  if (core) probeCache.delete(core);
}

export async function readRoutingRuntimeDirectory(core) {
  if (!core?.isAvailable?.()) return [];
  const [directory, manifests] = await Promise.all([
    core.runtimeInstancesList(),
    core.runtimeManifestsList(),
  ]);
  const definitions = new Map((manifests?.manifests ?? []).map((manifest) => [manifest.id, manifest]));
  const cached = probeCache.get(core);
  const probes = cached && cached.revision === directory.revision ? cached.probes : null;
  return [...(directory?.instances ?? []), ...(directory?.discoveredInstances ?? [])].flatMap((settings) => {
    const manifest = definitions.get(settings.manifestId);
    if (!manifest) return [];
    const kind = kinds[manifest.transport];
    const probe = probes?.get(settings.instanceId) ?? null;
    const capabilities = probe?.capabilities;
    const family = kind === 'codex' ? 'openai' : kind === 'claude_code' ? 'anthropic' : manifest.id;
    const models = (probe?.routingModels?.length ? probe.routingModels : (capabilities?.models ?? [])
      .map((id) => ({ id, label: id, family, supportsVision: false, reasoningEffortLevels: capabilities?.efforts })))
      .map((row) => ({ ...row, reasoningEffortLevels: modelReasoningLevels(row) }));
    const engineDefault = { id: 'default', label: 'Engine default', family, supportsVision: false };
    return [{
      instanceId: kind === 'peer' ? PEER_ROUTING_RUNTIME : settings.instanceId,
      manifestId: manifest.id,
      displayName: settings.displayName,
      kind,
      ready: settings.enabled && probe?.admitted === true,
      probing: settings.enabled && kind !== 'peer' && !probe,
      subtitle: probe?.version ?? manifest.shortDescription,
      supportsWorker: manifest.capabilities.workerEpisode,
      supportsDirect: manifest.capabilities.directChat,
      models: kind === 'peer' ? [] : [engineDefault, ...models.filter((model) => model.id !== 'default')],
    }];
  });
}
