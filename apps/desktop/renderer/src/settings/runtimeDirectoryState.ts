import type {
  RuntimeBinding, RuntimeInstanceList, RuntimeInstanceProbeResult, RuntimeInstanceSettings,
  RuntimeInstancesProbeResult, RuntimeKind, RuntimeManifest, RuntimeTransport,
} from '@peer-agent/protocol';

const TRANSPORT_KIND: Record<RuntimeTransport, RuntimeKind> = {
  peer_native: 'peer',
  codex_app_server: 'codex',
  claude_stream_json: 'claude_code',
  acp_stdio: 'acp',
};

export const runtimeProtocol: Record<RuntimeTransport, string> = {
  peer_native: 'Peer Native',
  codex_app_server: 'App Server',
  claude_stream_json: 'stream-json',
  acp_stdio: 'ACP · stdio',
};

export function presetRuntimeId(manifest: RuntimeManifest) {
  return manifest.category === 'builtin' ? 'peer-builtin' : `${manifest.id.replaceAll('_', '-')}-default`;
}

export function newRuntimeInstance(manifest: RuntimeManifest, instanceId = presetRuntimeId(manifest)): RuntimeInstanceSettings {
  const idle = manifest.settingsSchema.find(field => field.key === 'idleReleaseMinutes')?.default;
  return {
    instanceId, manifestId: manifest.id, displayName: manifest.displayName,
    enabled: true, authMode: manifest.authModes[0].id,
    idleReleaseMinutes: typeof idle === 'number' ? idle : undefined,
  };
}

export interface RuntimeDirectoryEntry {
  readonly manifest: RuntimeManifest;
  readonly instance: RuntimeInstanceSettings;
  readonly source: 'configured' | 'discovered' | 'catalog';
  readonly probe?: RuntimeInstanceProbeResult;
}

export function runtimeDirectoryEntries(manifests: readonly RuntimeManifest[], snapshot: RuntimeInstanceList,
  probes: Readonly<Record<string, RuntimeInstanceProbeResult>>): RuntimeDirectoryEntry[] {
  const byId = new Map(manifests.map(manifest => [manifest.id, manifest]));
  const entries: RuntimeDirectoryEntry[] = [];
  for (const [source, instances] of [['configured', snapshot.instances], ['discovered', snapshot.discoveredInstances]] as const) {
    for (const instance of instances) {
      const manifest = byId.get(instance.manifestId);
      if (manifest) entries.push({ manifest, instance, source, probe: probes[instance.instanceId] });
    }
  }
  for (const manifest of manifests) {
    const instance = newRuntimeInstance(manifest);
    if (!entries.some(row => row.instance.instanceId === instance.instanceId)) {
      entries.push({ manifest, instance, source: 'catalog', probe: probes[instance.instanceId] });
    }
  }
  return entries;
}

export function bindingForRuntime(entry: RuntimeDirectoryEntry): RuntimeBinding {
  const kind = TRANSPORT_KIND[entry.manifest.transport];
  return {
    kind,
    instanceId: entry.instance.instanceId,
    ...(kind === 'acp' ? { acpProductId: entry.manifest.id } : {}),
  };
}

export function findRuntime(entries: readonly RuntimeDirectoryEntry[], binding: RuntimeBinding | undefined, defaultId?: string) {
  if (!binding) return entries.find(row => row.instance.instanceId === defaultId);
  return entries.find(row => row.instance.instanceId === (binding.instanceId ?? presetRuntimeId(row.manifest))
    && TRANSPORT_KIND[row.manifest.transport] === binding.kind
    && (binding.kind !== 'acp' || row.manifest.id === binding.acpProductId));
}

export function runtimeSelectable(entry: RuntimeDirectoryEntry) {
  return entry.instance.enabled && (entry.manifest.category === 'builtin'
    || (entry.source === 'discovered' && entry.probe?.diagnostic === 'runtime_account_unverified')
    || (entry.source !== 'catalog' && entry.probe?.admitted === true));
}

export function acceptRuntimeProbes(
  revision: number | undefined,
  previous: Readonly<Record<string, RuntimeInstanceProbeResult>>,
  result: RuntimeInstancesProbeResult,
) {
  return result.revision === revision
    ? { ...previous, ...Object.fromEntries(result.probes.map(probe => {
      const old = previous[probe.instanceId];
      // Preserve the last display snapshot only. Never preserve admission on failure.
      return [probe.instanceId, !probe.admitted && old?.capabilities && !probe.capabilities?.models?.length
        ? { ...probe, capabilities: old.capabilities, routingModels: old.routingModels } : probe];
    })) }
    : previous;
}

export function runtimeDisplayName(entry: RuntimeDirectoryEntry, _zh: boolean) {
  return entry.manifest.category === 'builtin'
    ? 'Peer Core'
    : entry.instance.displayName;
}
