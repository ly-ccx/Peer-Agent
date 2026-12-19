import {
  modelReasoningLevels,
  PEER_ROUTING_RUNTIME,
  type RoutingRuntimeModel,
  type RoutingRuntimeOption,
  type RuntimeInstanceProbeResult,
} from '@peer-agent/protocol';

type RoutingRuntimeWithProbeFlag = RoutingRuntimeOption & { readonly probing?: boolean };

export interface MergedRoutingRuntimes {
  readonly runtimes: readonly RoutingRuntimeOption[];
  readonly probingIds: ReadonlySet<string>;
  readonly probeSignature: string;
}

function modelsFromProbe(runtime: RoutingRuntimeOption, probe: RuntimeInstanceProbeResult): readonly RoutingRuntimeModel[] {
  const family = runtime.kind === 'codex'
    ? 'openai'
    : runtime.kind === 'claude_code'
      ? 'anthropic'
      : runtime.manifestId;
  const capabilities = probe.capabilities;
  const probedModels = (probe.routingModels?.length
    ? probe.routingModels
    : (capabilities?.models ?? []).map((id) => ({
        id,
        label: id,
        family,
        supportsVision: false,
        reasoningEffortLevels: capabilities?.efforts,
      })))
    .map((row) => ({ ...row, reasoningEffortLevels: modelReasoningLevels(row) }));
  const engineDefault: RoutingRuntimeModel = {
    id: 'default',
    label: 'Engine default',
    family,
    supportsVision: false,
  };
  return [engineDefault, ...probedModels.filter((model) => model.id !== 'default')];
}

/**
 * Merges live background runtime probes from useRuntimeDirectory() into the
 * fast initial routing runtime list without replacing form drafts or triggering
 * a loading reload.
 */
export function mergeRoutingRuntimes(
  baseRuntimes: readonly RoutingRuntimeOption[],
  probes: Readonly<Record<string, RuntimeInstanceProbeResult>>,
  checking: ReadonlySet<string>,
): MergedRoutingRuntimes {
  const probingIds = new Set<string>();
  const runtimes = baseRuntimes.map((entry) => {
    if (entry.kind === 'peer' || entry.instanceId === PEER_ROUTING_RUNTIME) return entry;
    const probe = probes[entry.instanceId];
    if (probe) {
      return {
        ...entry,
        ready: probe.admitted === true,
        subtitle: probe.version ?? entry.subtitle,
        models: modelsFromProbe(entry, probe),
      };
    }
    const flagged = (entry as RoutingRuntimeWithProbeFlag).probing === true;
    if (checking.has(entry.instanceId) || flagged) {
      probingIds.add(entry.instanceId);
    }
    return entry;
  });

  const probeSignature = Object.entries(probes)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([id, probe]) => `${id}:${probe.admitted ? '1' : '0'}:${probe.routingModels?.length ?? probe.capabilities?.models?.length ?? 0}:${probe.version ?? ''}:${JSON.stringify(
      [...(probe.routingModels?.length ? probe.routingModels.map(m => m.id) : probe.capabilities?.models ?? [])].sort(),
    )}`)
    .join('|');

  return { runtimes, probingIds, probeSignature };
}
