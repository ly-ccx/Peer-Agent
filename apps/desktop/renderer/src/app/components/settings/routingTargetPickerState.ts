import { modelReasoningLevels, PEER_ROUTING_RUNTIME, routingRuntimeId, type ModelReasoningEffort, type RoutingRuntimeModel, type RoutingRuntimeOption, type RoutingTargetBinding } from '@peer-agent/protocol';

export function routingModel(runtime: RoutingRuntimeOption | undefined, id: string | undefined) {
  return runtime?.models.find((model) => model.id === (id || 'default'));
}

export function routingPickerEfforts(model: RoutingRuntimeModel | undefined): readonly (ModelReasoningEffort | null)[] {
  const levels = model ? modelReasoningLevels(model) : [];
  if (!levels.length) return [];
  // null is "follow the model default". A declared `default` is that same choice when `medium` exists, and a distinct middle level otherwise.
  return [null, ...levels.filter(effort => effort !== 'default' || !levels.includes('medium'))];
}

export function routingPickerDirectory(
  runtimes: readonly RoutingRuntimeOption[],
  query: string,
  peerOnly: boolean,
  vision: boolean,
) {
  const search = query.trim().toLowerCase();
  return runtimes.flatMap((runtime) => {
    if (peerOnly && runtime.instanceId !== PEER_ROUTING_RUNTIME) return [];
    const engineMatch = [runtime.displayName, runtime.manifestId, runtime.instanceId]
      .some((value) => value.toLowerCase().includes(search));
    const models = runtime.models.filter((model) => (!vision || model.supportsVision)
      && (engineMatch || [model.id, model.label, model.providerName, model.family]
        .some((value) => value?.toLowerCase().includes(search))));
    return engineMatch || models.length ? [{ ...runtime, models }] : [];
  });
}

export function routingPickerSelection(runtime: RoutingRuntimeOption, model: RoutingRuntimeModel, current?: RoutingTargetBinding) {
  const same = routingRuntimeId(current) === runtime.instanceId && current?.modelId === model.id;
  const effort = same ? current.reasoningEffort : undefined;
  return {
    target: {
      runtimeId: runtime.instanceId, modelId: model.id,
      ...(effort && model.reasoningEffortLevels?.includes(effort) ? { reasoningEffort: effort } : {}),
      ...(same && model.supportsFastMode && current.fastMode ? { fastMode: true } : {}),
    },
    confirm: Boolean(model.reasoningEffortLevels?.length || model.supportsFastMode),
  };
}
