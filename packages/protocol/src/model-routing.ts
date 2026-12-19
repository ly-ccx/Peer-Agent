import type { RuntimeKind } from './project.ts';
import { isModelReasoningEffort, modelDefaultReasoningEffort, modelReasoningLevels, type ModelReasoningEffort } from './model-reasoning.ts';
/**
 * Role and tier model routing. Resolution is pure; hosts apply the result.
 * Order and filters follow ADR 83. An empty candidate set is an error, not a silent downgrade.
 */

export type ModelTier = 'strong' | 'fast' | 'economy' | 'vision';

export type ModelRole =
  | 'project_agent'
  | 'session_worker'
  | 'explorer'
  | 'verifier'
  | 'visual_verifier'
  | 'memory_curator'
  | 'objective_probe'
  | 'compactor'
  | 'input_predictor';

export const PEER_ROUTING_RUNTIME = 'local:peer';

export interface RoutingTargetBinding {
  readonly runtimeId?: string;
  /** A Peer model-provider ID, or the external instance's native model ID. */
  readonly modelId?: string;
  readonly reasoningEffort?: ModelReasoningEffort | null;
  readonly fastMode?: boolean;
}

export function normalizeRoutingTarget(value: unknown): RoutingTargetBinding | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const runtimeId = typeof raw.runtimeId === 'string' && raw.runtimeId.trim() || PEER_ROUTING_RUNTIME;
  const modelId = typeof raw.modelId === 'string' && raw.modelId.trim() || (runtimeId === PEER_ROUTING_RUNTIME ? '' : 'default');
  if (!modelId) return undefined;
  return {
    runtimeId, modelId,
    ...(raw.reasoningEffort === null || isModelReasoningEffort(raw.reasoningEffort) ? { reasoningEffort: raw.reasoningEffort } : {}),
    ...(typeof raw.fastMode === 'boolean' ? { fastMode: raw.fastMode } : {}),
  };
}

export interface RoutingRuntimeModel {
  readonly id: string;
  readonly label: string;
  readonly family: string;
  readonly supportsVision: boolean;
  readonly supportsFastMode?: boolean;
  readonly groupId?: string;
  readonly providerName?: string;
  readonly reasoningEffortLevels?: readonly ModelReasoningEffort[];
  readonly defaultReasoningEffort?: ModelReasoningEffort;
}

export interface RoutingRuntimeOption {
  readonly instanceId: string;
  readonly manifestId: string;
  readonly displayName: string;
  readonly kind: RuntimeKind;
  readonly ready: boolean;
  readonly subtitle: string;
  readonly models: readonly RoutingRuntimeModel[];
  readonly supportsWorker?: boolean;
  readonly supportsDirect?: boolean;
}

export function routingRuntimeId(target?: RoutingTargetBinding): string {
  return target?.runtimeId || PEER_ROUTING_RUNTIME;
}

export function isPeerOnlyRoutingRole(role: ModelRole): boolean {
  return role === 'memory_curator' || role === 'compactor'
    || role === 'objective_probe' || role === 'input_predictor';
}

export type RoleSetting = (
  | { readonly mode: 'tier'; readonly tier: ModelTier }
  | { readonly mode: 'fixed'; readonly modelProviderId?: string; readonly target?: RoutingTargetBinding }
  | { readonly mode: 'auto'; readonly pool: readonly string[] }
) & {
  /** Undefined inherits the tier; null explicitly uses the model default. */
  readonly reasoningEffort?: ModelReasoningEffort | null;
  /** Undefined inherits the tier; false explicitly selects the normal channel. */
  readonly fastMode?: boolean;
  readonly savedAutoPool?: readonly string[];
};

export interface ModelTierBinding {
  readonly primary?: string;
  readonly primaryTarget?: RoutingTargetBinding;
  readonly fallbackTargets?: readonly RoutingTargetBinding[];
  readonly fallbacks?: readonly string[];
  readonly reasoningEffort?: ModelReasoningEffort;
  readonly fastMode?: boolean;
}

export function tierRoutingTargets(binding?: ModelTierBinding): RoutingTargetBinding[] {
  if (!binding) return [];
  const legacyParameters = {
    ...(binding.reasoningEffort !== undefined ? { reasoningEffort: binding.reasoningEffort } : {}),
    ...(binding.fastMode !== undefined ? { fastMode: binding.fastMode } : {}),
  };
  const peer = (modelId: string): RoutingTargetBinding => ({ runtimeId: PEER_ROUTING_RUNTIME, modelId, ...legacyParameters });
  return [
    ...(binding.primaryTarget ? [binding.primaryTarget] : binding.primary ? [peer(binding.primary)] : []),
    ...(binding.fallbackTargets ?? (binding.fallbacks ?? []).filter(Boolean).map(peer)),
  ];
}

/** Admission matches the existing priority request encoders, never a model-name guess. */
export function modelSupportsFastMode(provider: { readonly authMethod?: unknown }): boolean {
  return provider.authMethod === 'oauth_chatgpt' || provider.authMethod === 'oauth_grok';
}

export function routingParameters(setting: RoleSetting, tiers: Partial<Record<ModelTier, ModelTierBinding>>) {
  const tier = setting.mode === 'tier' ? tiers[setting.tier] : undefined;
  const target = setting.mode === 'fixed' ? setting.target : tier?.primaryTarget;
  const effort = target ? target.reasoningEffort : tier?.reasoningEffort;
  return {
    reasoningEffort: (setting.reasoningEffort === undefined ? effort : setting.reasoningEffort) ?? undefined,
    fastMode: setting.fastMode ?? (target ? target.fastMode : tier?.fastMode) ?? false,
  };
}

export interface ModelRoutingSettings {
  readonly tiers: Partial<Record<ModelTier, ModelTierBinding>>;
  readonly roles: Partial<Record<ModelRole, RoleSetting>>;
  readonly verifierPreferDifferentFamily: boolean;
  readonly dailySpendCapUsd?: number;
  readonly roleSpendCaps?: Partial<Record<ModelRole, number>>;
}

export interface ProjectModelScope {
  /** Allow-list. A project may only tighten the global set. */
  readonly modelProviderIds?: readonly string[];
  readonly families?: readonly string[];
  readonly localOnly?: boolean;
}

export interface ProjectModelPolicy {
  readonly scope?: ProjectModelScope;
  readonly overrides?: Partial<Record<ModelRole, RoleSetting>>;
}

export type ModelSelectionSource =
  | 'this_request'
  | 'task'
  | 'objective'
  | 'project'
  | 'global'
  | 'auto';

export interface RuntimeModelSelection {
  readonly providerId: string;
  readonly runtimeId?: string;
  readonly modelId: string;
  readonly modelProviderId: string;
  readonly reasoningEffort?: string;
  /** Subscription priority channel. Encoding still admits only ChatGPT and Grok OAuth. */
  readonly fastMode?: boolean;
  readonly family: string;
}

export interface ModelSelectionSnapshot {
  readonly worker: RuntimeModelSelection;
  readonly explorer: RuntimeModelSelection;
  readonly verifier: RuntimeModelSelection & { readonly sameFamilyAsWorker: boolean };
  readonly visualVerifier?: RuntimeModelSelection;
  readonly source: Readonly<Record<string, ModelSelectionSource>>;
  readonly autoReason?: string;
  readonly resolvedAt: string;
}

/** Model row shown in the routing menu. Shared by main projection and the renderer. */
export interface ModelRoutingMenuOption {
  readonly id: string;
  readonly label: string;
  readonly providerName: string;
  readonly groupId: string;
  readonly model: string;
  readonly authMethod: string;
  readonly supportsVision: boolean;
  readonly supportsTools: boolean;
  readonly supportsStructured: boolean;
  readonly contextTokens: number;
  readonly available?: boolean;
  readonly reasoningEffortLevels?: readonly ModelReasoningEffort[];
  readonly defaultReasoningEffort?: ModelReasoningEffort;
}

export interface ModelRoutingView {
  readonly routing: ModelRoutingSettings;
  readonly providers: readonly ModelRoutingMenuOption[];
  readonly runtimes?: readonly RoutingRuntimeOption[];
  readonly singleModel: boolean;
}

export interface ModelRoutingPreviewRow {
  readonly role: ModelRole;
  readonly ok: boolean;
  readonly modelProviderId: string | null;
  readonly runtimeId?: string;
  readonly runtimeName?: string;
  readonly runtimeKind?: RuntimeKind;
  readonly manifestId?: string;
  readonly modelId?: string;
  readonly crossSource?: 'engine' | 'family' | 'same';
  readonly peerCoreFallback?: boolean;
  readonly reasoningEffort?: string | null;
  readonly fastMode?: boolean | null;
  readonly label: string;
  readonly source: string | null;
  readonly missing: string | null;
  readonly reason: string | null;
  readonly spendExceeded: boolean;
  readonly sameFamilyAsWorker: boolean | null;
}

export interface ModelRoutingPreview extends ModelRoutingView {
  readonly resolutions: readonly ModelRoutingPreviewRow[];
}

export interface BotRoleModelView {
  readonly resolution: ModelResolution;
  readonly eligibleModelIds: readonly string[];
}
export type BotModelViews = Partial<Record<ModelRole, BotRoleModelView>>;

/** Project one configured provider into the routing menu contract. */
export function projectModelRoutingMenuOption(provider: {
  readonly id?: unknown;
  readonly groupId?: unknown;
  readonly name?: unknown;
  readonly model?: unknown;
  readonly modelLabel?: unknown;
  readonly authMethod?: unknown;
  readonly supportsVision?: unknown;
  readonly supportsTools?: unknown;
  readonly supportsStructured?: unknown;
  readonly capabilities?: { readonly toolUse?: unknown } | null;
  readonly contextWindow?: unknown;
  readonly apiKeyConfigured?: unknown;
  readonly enabled?: unknown;
  readonly supportsReasoning?: unknown;
  readonly reasoningEffortLevels?: unknown;
  readonly reasoningEffortMap?: unknown;
  readonly reasoningEffort?: unknown;
  readonly reasoningDefaultEffort?: unknown;
  readonly defaultEffort?: unknown;
} | null | undefined): ModelRoutingMenuOption | null {
  if (!provider || typeof provider.id !== 'string' || !provider.id.trim()) return null;
  const id = provider.id.trim();
  const groupId = typeof provider.groupId === 'string' && provider.groupId.trim()
    ? provider.groupId.trim()
    : id;
  const label = [provider.modelLabel, provider.model, provider.name, id]
    .find((value) => typeof value === 'string' && value.trim());
  const context = Number(provider.contextWindow);
  return {
    id,
    label: typeof label === 'string' ? label.trim() : id,
    providerName: typeof provider.name === 'string' ? provider.name.trim() : '',
    groupId,
    model: typeof provider.model === 'string' ? provider.model.trim() : '',
    authMethod: typeof provider.authMethod === 'string' ? provider.authMethod.trim() : '',
    supportsVision: provider.supportsVision === true,
    supportsTools: provider.supportsTools !== false && provider.capabilities?.toolUse !== false,
    supportsStructured: provider.supportsStructured !== false,
    contextTokens: Number.isFinite(context) && context > 0 ? context : 128_000,
    available: provider.enabled !== false && provider.apiKeyConfigured === true,
    reasoningEffortLevels: modelReasoningLevels(provider),
    defaultReasoningEffort: modelDefaultReasoningEffort(provider),
  };
}

export interface CatalogModel {
  readonly runtimeId?: string;
  readonly supportsWorker?: boolean;
  readonly supportsDirect?: boolean;
  readonly modelProviderId: string;
  readonly providerId: string;
  readonly modelId: string;
  readonly family: string;
  readonly tools?: boolean;
  readonly vision?: boolean;
  readonly structured?: boolean;
  readonly contextTokens?: number;
  readonly local?: boolean;
  readonly reasoningEffort?: string;
  readonly reasoningEffortLevels?: readonly ModelReasoningEffort[];
  readonly supportsFastMode?: boolean;
}

export type ModelResolution =
  | {
      readonly ok: true;
      readonly selection: RuntimeModelSelection;
      readonly source: ModelSelectionSource;
      readonly sameFamilyAsWorker?: boolean;
      readonly crossSource?: 'engine' | 'family' | 'same';
      readonly peerCoreFallback?: boolean;
    }
  | {
      readonly ok: false;
      readonly reason: 'capability' | 'scope' | 'auto_pool' | 'empty' | 'reasoning' | 'fast_mode';
      readonly missing: string;
    };

export interface RoleModelRequest {
  readonly role: ModelRole;
  readonly catalog: readonly CatalogModel[];
  readonly routing: ModelRoutingSettings;
  readonly projectPolicy?: ProjectModelPolicy | null;
  readonly taskOverride?: RoleSetting | null;
  readonly requestPreference?: { readonly modelProviderId: string; readonly reason?: string } | null;
  readonly defaultPeerModelId?: string;
  readonly workerModel?: { readonly runtimeId?: string; readonly family?: string; readonly providerId?: string; readonly modelProviderId?: string } | null;
  readonly taskRequiresVision?: boolean;
  readonly requiredContextTokens?: number;
}

const EXPLORER_MIN_CONTEXT = 8_000;

function roleNeeds(input: RoleModelRequest): { tools: boolean; vision: boolean; structured: boolean; minContext: number } {
  const context = input.requiredContextTokens ?? 0;
  switch (input.role) {
    case 'project_agent':
      return { tools: true, vision: false, structured: false, minContext: 0 };
    case 'session_worker':
      return { tools: true, vision: input.taskRequiresVision === true, structured: false, minContext: 0 };
    case 'explorer':
      return { tools: true, vision: false, structured: false, minContext: Math.max(context, EXPLORER_MIN_CONTEXT) };
    case 'verifier':
      return { tools: true, vision: false, structured: false, minContext: 0 };
    case 'visual_verifier':
      return { tools: false, vision: true, structured: false, minContext: 0 };
    case 'memory_curator':
      return { tools: false, vision: false, structured: true, minContext: 0 };
    case 'objective_probe':
      return { tools: true, vision: false, structured: false, minContext: 0 };
    case 'compactor':
    case 'input_predictor':
      return { tools: false, vision: false, structured: false, minContext: Math.max(context, 1) };
    default:
      return { tools: false, vision: false, structured: false, minContext: 0 };
  }
}

function meetsCapability(model: CatalogModel, needs: ReturnType<typeof roleNeeds>): boolean {
  if (needs.tools && model.tools !== true) return false;
  if (needs.vision && model.vision !== true) return false;
  if (needs.structured && model.structured !== true) return false;
  if (needs.minContext > 0 && (model.contextTokens ?? 0) < needs.minContext) return false;
  return true;
}

function inScope(model: CatalogModel, policy: ProjectModelPolicy | null | undefined): boolean {
  const scope = policy?.scope;
  if (!scope) return true;
  if (scope.modelProviderIds && scope.modelProviderIds.length > 0 && !scope.modelProviderIds.includes(model.modelProviderId)) {
    return false;
  }
  if (scope.families && scope.families.length > 0 && !scope.families.includes(model.family)) return false;
  if (scope.localOnly === true && model.local !== true) return false;
  return true;
}

function missingText(input: RoleModelRequest, reason: Extract<ModelResolution, { ok: false }>['reason']): string {
  if (reason === 'fast_mode') return '所选连接不支持快速通道，请选择正常通道或支持的连接';
  if (reason === 'reasoning') return '所选模型不支持该推理强度';
  if (reason === 'auto_pool') return '所选模型不在自动池内';
  const localOnly = input.projectPolicy?.scope?.localOnly === true;
  if (input.role === 'visual_verifier') {
    if (localOnly) return '本项目只允许本地模型，但没有能看图的本地模型';
    if (reason === 'scope') return '本项目的模型范围里没有能看图的模型';
    if (reason === 'empty') return '没有可用的模型';
    return '没有能看图的模型';
  }
  if (reason === 'scope') return '本项目的模型范围里没有满足该角色要求的模型';
  if (reason === 'capability') return '没有满足该角色能力要求的模型';
  return '没有可用的模型';
}

function expandSetting(setting: RoleSetting, routing: ModelRoutingSettings): readonly string[] {
  if (setting.mode === 'fixed') return setting.modelProviderId ? [setting.modelProviderId] : [];
  if (setting.mode === 'auto') return setting.pool.filter((id): id is string => typeof id === 'string' && Boolean(id.trim()));
  const binding = routing.tiers[setting.tier];
  if (!binding) return [];
  return [binding.primary, ...(binding.fallbacks ?? [])].filter((id): id is string => typeof id === 'string' && Boolean(id.trim()));
}

function sameFamily(
  model: CatalogModel,
  worker: RoleModelRequest['workerModel'],
): boolean {
  if (!worker) return false;
  if (worker.family) return model.family === worker.family;
  if (worker.providerId) return model.providerId === worker.providerId;
  if (worker.modelProviderId) return model.modelProviderId === worker.modelProviderId;
  return false;
}

function crossSource(model: CatalogModel, worker: RoleModelRequest['workerModel']) {
  if (!worker) return undefined;
  if ((model.runtimeId ?? PEER_ROUTING_RUNTIME) !== (worker.runtimeId ?? PEER_ROUTING_RUNTIME)) return 'engine';
  return sameFamily(model, worker) ? 'same' : 'family';
}

function orderCandidates(
  models: readonly CatalogModel[],
  input: RoleModelRequest,
): CatalogModel[] {
  if (input.role !== 'verifier' || input.routing.verifierPreferDifferentFamily !== true) return [...models];
  const different = models.filter((model) => crossSource(model, input.workerModel) !== 'same');
  const same = models.filter((model) => crossSource(model, input.workerModel) === 'same');
  return [...different, ...same];
}

function toSelection(model: CatalogModel): RuntimeModelSelection {
  return {
    providerId: model.providerId,
    ...(model.runtimeId ? { runtimeId: model.runtimeId } : {}),
    modelId: model.modelId,
    modelProviderId: model.modelProviderId,
    family: model.family,
    ...(model.reasoningEffort ? { reasoningEffort: model.reasoningEffort } : {}),
  };
}

interface Layer {
  readonly source: ModelSelectionSource;
  readonly setting: RoleSetting;
  readonly requestedId?: string;
}

/** The auto pool that constrains a this-request pick. A fixed or tier override above it does not. */
function constrainingAutoPool(input: RoleModelRequest): readonly string[] | null {
  if (input.taskOverride?.mode === 'fixed' || input.taskOverride?.mode === 'tier') return null;
  if (input.taskOverride?.mode === 'auto') return input.taskOverride.pool;
  const projectOverride = input.projectPolicy?.overrides?.[input.role];
  if (projectOverride?.mode === 'fixed' || projectOverride?.mode === 'tier') return null;
  if (projectOverride?.mode === 'auto') return projectOverride.pool;
  const globalSetting = input.routing.roles[input.role];
  if (globalSetting?.mode === 'auto') return globalSetting.pool;
  return null;
}

function layersOf(input: RoleModelRequest): Layer[] {
  const layers: Layer[] = [];
  const requestedId = input.requestPreference?.modelProviderId;
  const autoPool = constrainingAutoPool(input);
  if (requestedId && autoPool) {
    layers.push({
      source: 'auto',
      setting: { mode: 'auto', pool: autoPool },
      requestedId,
    });
  } else if (requestedId) {
    layers.push({
      source: 'this_request',
      setting: { mode: 'fixed', modelProviderId: requestedId },
      requestedId,
    });
  }
  if (!requestedId) {
    if (input.taskOverride) layers.push({ source: 'task', setting: input.taskOverride });
    const projectOverride = input.projectPolicy?.overrides?.[input.role];
    if (projectOverride) layers.push({ source: 'project', setting: projectOverride });
    const globalSetting = input.routing.roles[input.role];
    if (globalSetting) layers.push({ source: 'global', setting: globalSetting });
  }
  return layers;
}

function fail(input: RoleModelRequest, reason: Extract<ModelResolution, { ok: false }>['reason']): ModelResolution {
  return { ok: false, reason, missing: missingText(input, reason) };
}

/**
 * Pick one model for a role. The first configured layer wins.
 * Capability and project scope filter that layer; they do not silently fall through.
 */
export function resolveRoleModel(input: RoleModelRequest): ModelResolution {
  const catalog = new Map(input.catalog.filter((model) => !model.runtimeId || model.runtimeId === PEER_ROUTING_RUNTIME)
    .map((model) => [model.modelProviderId, model]));
  const needs = roleNeeds(input);
  const layers = layersOf(input);
  if (layers.length === 0) return fail(input, 'empty');

  for (const layer of layers) {
    if (layer.setting.mode === 'auto' && layer.requestedId && !layer.setting.pool.includes(layer.requestedId)) {
      return fail(input, 'auto_pool');
    }
    const tier = layer.setting.mode === 'tier' ? input.routing.tiers[layer.setting.tier] : undefined;
    if (tier?.primaryTarget || tier?.fallbackTargets || (layer.setting.mode === 'fixed' && layer.setting.target)) {
      return resolveRoutingTargets(input, layer);
    }
    const ids = layer.setting.mode === 'auto' && layer.requestedId
      ? [layer.requestedId]
      : expandSetting(layer.setting, input.routing);
    if (ids.length === 0) continue;
    const models = ids
      .map((id) => catalog.get(id))
      .filter((model): model is CatalogModel => Boolean(model));
    const eligible: CatalogModel[] = [];
    let layerScopeReject = false;
    let layerCapabilityReject = false;
    for (const model of models) {
      if (!inScope(model, input.projectPolicy)) {
        layerScopeReject = true;
        continue;
      }
      if (!meetsCapability(model, needs)) {
        layerCapabilityReject = true;
        continue;
      }
      eligible.push(model);
    }
    if (eligible.length === 0) {
      if (layerScopeReject && !layerCapabilityReject) return fail(input, 'scope');
      if (layerCapabilityReject) return fail(input, 'capability');
      return fail(input, 'empty');
    }
    const ordered = orderCandidates(eligible, input);
    const chosen = ordered[0];
    if (!chosen) return fail(input, 'empty');
    const parameters = routingParameters(layer.setting, input.routing.tiers);
    const requestedEffort = parameters.reasoningEffort;
    if (requestedEffort !== undefined && !chosen.reasoningEffortLevels?.includes(requestedEffort)) return fail(input, 'reasoning');
    if (parameters.fastMode && chosen.supportsFastMode !== true) return fail(input, 'fast_mode');
    const source: ModelSelectionSource = layer.setting.mode === 'auto' ? 'auto' : layer.source;
    return {
      ok: true,
      selection: {
        ...toSelection(chosen),
        ...(requestedEffort !== undefined ? { reasoningEffort: requestedEffort } : {}),
        fastMode: parameters.fastMode,
      },
      source,
      ...(input.role === 'verifier'
        ? { sameFamilyAsWorker: sameFamily(chosen, input.workerModel), ...(input.workerModel?.runtimeId ? { crossSource: crossSource(chosen, input.workerModel) } : {}) }
        : {}),
    };
  }

  return fail(input, 'empty');
}

/** Target bindings carry their own options, so each fallback is checked independently. */
function resolveRoutingTargets(input: RoleModelRequest, layer: Layer): ModelResolution {
  const { setting } = layer;
  const targets = setting.mode === 'fixed'
    ? setting.target ? [setting.target] : []
    : setting.mode === 'tier' ? tierRoutingTargets(input.routing.tiers[setting.tier]) : [];
  const peerOnly = isPeerOnlyRoutingRole(input.role);
  const peerCoreFallback = peerOnly && setting.mode === 'tier'
    && routingRuntimeId(targets[0]) !== PEER_ROUTING_RUNTIME;
  const needs = roleNeeds(input);
  if (setting.mode === 'tier' && setting.tier === 'vision') needs.vision = true;
  const available = targets.map((target) => ({ target, useModelDefaults: false }));
  if (peerCoreFallback) {
    const peerModels = input.catalog
      .filter((model) => !model.runtimeId || model.runtimeId === PEER_ROUTING_RUNTIME)
      .sort((a, b) => Number(b.modelProviderId === input.defaultPeerModelId) - Number(a.modelProviderId === input.defaultPeerModelId));
    available.push(...peerModels.map((model) => ({
      target: { modelId: model.modelProviderId },
      useModelDefaults: true,
    })));
  }
  let rejection: Extract<ModelResolution, { ok: false }>['reason'] = 'empty';
  const candidates = available.flatMap(({ target, useModelDefaults }) => {
    const runtimeId = routingRuntimeId(target);
    if (peerOnly && runtimeId !== PEER_ROUTING_RUNTIME) return [];
    const peer = runtimeId === PEER_ROUTING_RUNTIME;
    const model = input.catalog.find((entry) => (entry.runtimeId ?? PEER_ROUTING_RUNTIME) === runtimeId
      && (peer ? entry.modelProviderId === target.modelId : entry.modelId === (target.modelId || 'default')));
    if (!model) return [];
    if (!inScope(model, input.projectPolicy)) {
      rejection = 'scope';
      return [];
    }
    if (!meetsCapability(model, needs)
      || (input.role === 'project_agent' && model.supportsDirect === false)
      || (input.role !== 'project_agent' && !peerOnly && model.supportsWorker === false)) {
      rejection = 'capability';
      return [];
    }
    const reasoningEffort = useModelDefaults ? undefined : setting.reasoningEffort === undefined
      ? target.reasoningEffort : setting.reasoningEffort;
    const fastMode = !useModelDefaults && (setting.fastMode ?? target.fastMode ?? false);
    if (reasoningEffort != null && !model.reasoningEffortLevels?.includes(reasoningEffort)) {
      rejection = 'reasoning';
      return [];
    }
    if (fastMode && !model.supportsFastMode) {
      rejection = 'fast_mode';
      return [];
    }
    return [{ model, reasoningEffort, fastMode }];
  });
  const ordered = orderCandidates(candidates.map(({ model }) => model), input);
  const chosen = candidates.find(({ model }) => model === ordered[0]);
  if (!chosen) return fail(input, rejection);
  const { model, reasoningEffort, fastMode } = chosen;
  return {
    ok: true,
    selection: {
      ...toSelection(model),
      ...(reasoningEffort != null ? { reasoningEffort } : {}),
      fastMode,
    },
    source: layer.source,
    ...(input.role === 'verifier' ? {
      sameFamilyAsWorker: sameFamily(model, input.workerModel),
      crossSource: crossSource(model, input.workerModel),
    } : {}),
    ...(peerCoreFallback ? { peerCoreFallback: true } : {}),
  };
}
