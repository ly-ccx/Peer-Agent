import { normalizeInputPredictionSettings, isModelReasoningEffort, modelReasoningLevels, modelSupportsFastMode, projectModelRoutingMenuOption, routingRuntimeId, tierRoutingTargets, isPeerOnlyRoutingRole, PEER_ROUTING_RUNTIME } from '@peer-agent/protocol';
import {
  isRoutableProvider,
  normalizeProjectAgentSettings,
  resolveRoleRoute,
  resolveStoredModelRouting,
} from './host-runtime/index.mjs';

function assertFunction(value, label) {
  if (typeof value !== 'function') throw new TypeError(`${label} must be a function`);
  return value;
}

function isRecord(value) {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value));
}

function projectAgentPartial(before, partial) {
  if (!isRecord(partial) || !isRecord(partial.projectAgent)) return partial;
  const current = isRecord(before?.projectAgent) ? before.projectAgent : {};
  const requestedHours = isRecord(partial.projectAgent.quietHours) ? partial.projectAgent.quietHours : null;
  const quietHours = requestedHours
    ? { ...(isRecord(current.quietHours) ? current.quietHours : {}), ...requestedHours }
    : current.quietHours;
  return {
    ...partial,
    projectAgent: {
      ...current,
      ...partial.projectAgent,
      ...normalizeProjectAgentSettings({
        ...current,
        ...partial.projectAgent,
        ...(quietHours ? { quietHours } : {}),
      }),
    },
  };
}

export function createSettingsApplicationService({
  getSettings,
  mergeSettings,
  applyAppearance,
  normalizeSystemInstructions,
  recordInstructionBaseline,
  resolveLocalAccessLevel,
  setSessionAccessLevel,
  setRuntimeAccessLevel,
  chooseExportDirectory,
  chooseImportDirectory,
  exportBundle,
  importBundle,
  diagnostics,
  setSessionLocale,
  rebuildAppMenu,
  getSession,
} = {}) {
  const read = assertFunction(getSettings, 'getSettings');
  const merge = assertFunction(mergeSettings, 'mergeSettings');
  const publishAppearance = assertFunction(applyAppearance, 'applyAppearance');
  const normalizeInstructions = assertFunction(
    normalizeSystemInstructions,
    'normalizeSystemInstructions',
  );
  const recordBaseline = assertFunction(recordInstructionBaseline, 'recordInstructionBaseline');
  const resolveAccess = assertFunction(resolveLocalAccessLevel, 'resolveLocalAccessLevel');
  const setSessionAccess = assertFunction(setSessionAccessLevel, 'setSessionAccessLevel');
  const setRuntimeAccess = assertFunction(setRuntimeAccessLevel, 'setRuntimeAccessLevel');
  const pickExportDirectory = assertFunction(chooseExportDirectory, 'chooseExportDirectory');
  const pickImportDirectory = assertFunction(chooseImportDirectory, 'chooseImportDirectory');
  const writeBundle = assertFunction(exportBundle, 'exportBundle');
  const readBundle = assertFunction(importBundle, 'importBundle');
  const readDiagnostics = assertFunction(diagnostics, 'diagnostics');
  const setLocale = assertFunction(setSessionLocale, 'setSessionLocale');
  const rebuildMenu = assertFunction(rebuildAppMenu, 'rebuildAppMenu');
  const readSession = assertFunction(getSession, 'getSession');

  function get() {
    return read();
  }

  function update(partial) {
    const before = read();
    if (isRecord(partial) && Object.prototype.hasOwnProperty.call(partial, 'inputPrediction')) {
      const value = partial.inputPrediction;
      if (!isRecord(value) || value.schemaVersion !== 1
        || typeof value.enabled !== 'boolean' || typeof value.continuationEnabled !== 'boolean'
        || !Array.isArray(value.disabledWorkspaceIds) || value.disabledWorkspaceIds.some(id => typeof id !== 'string' || !id || id.length > 200)
        || ['dailyRequestLimit', 'dailyTokenLimit'].some(key => !Number.isSafeInteger(value[key]) || value[key] < 0)) {
        throw new Error('INVALID_INPUT_PREDICTION_SETTINGS');
      }
      partial = { ...partial, inputPrediction: normalizeInputPredictionSettings(value) };
    }
    const request = projectAgentPartial(before, partial);
    const next = merge(request);
    if (isRecord(partial) && Object.prototype.hasOwnProperty.call(partial, 'appearance')) {
      publishAppearance(next.appearance);
    }
    if (
      isRecord(partial)
      && Object.prototype.hasOwnProperty.call(partial, 'systemInstructions')
      && normalizeInstructions(before.systemInstructions) !== normalizeInstructions(next.systemInstructions)
    ) {
      recordBaseline(next.systemInstructions);
    }
    if (isRecord(partial) && Object.prototype.hasOwnProperty.call(partial, 'localAccessLevel')) {
      const accessLevel = resolveAccess(next.localAccessLevel);
      setSessionAccess(accessLevel);
      setRuntimeAccess(accessLevel);
      if (next.localAccessLevel !== accessLevel) {
        merge({ localAccessLevel: accessLevel });
        return { ...next, localAccessLevel: accessLevel };
      }
    }
    return next;
  }

  function getDeveloperSettings() {
    return read().developer ?? {};
  }

  function updateDeveloperSettings(partial) {
    const current = read().developer;
    const currentDeveloper = isRecord(current) ? current : {};
    const nextPartial = isRecord(partial) ? partial : {};
    const next = { ...currentDeveloper, ...nextPartial };
    merge({ developer: next });
    return next;
  }

  function resetDeveloperSettings() {
    merge({ developer: {} });
    return {};
  }

  async function exportSettings() {
    const targetDirectory = await pickExportDirectory();
    if (!targetDirectory) return { canceled: true, exported: [] };
    return { canceled: false, ...writeBundle(targetDirectory) };
  }

  async function importSettings() {
    const sourceDirectory = await pickImportDirectory();
    if (!sourceDirectory) return { canceled: true, imported: [] };
    return { canceled: false, ...readBundle(sourceDirectory) };
  }

  function updateLocale(payload) {
    setLocale(payload.locale);
    merge({ locale: payload.locale });
    rebuildMenu();
    return readSession();
  }

  function getModelRouting(providers = []) {
    return resolveStoredModelRouting(read().modelRouting, Array.isArray(providers) ? providers : []);
  }

  function validateTarget(target, providers, runtimes, vision) {
    if (!isRecord(target) || (target.runtimeId !== undefined && typeof target.runtimeId !== 'string')
      || (target.modelId !== undefined && typeof target.modelId !== 'string')) throw new Error('INVALID_MODEL_ROUTING');
    if (target.reasoningEffort != null && !isModelReasoningEffort(target.reasoningEffort)) throw new Error('INVALID_REASONING_EFFORT');
    if (target.fastMode !== undefined && typeof target.fastMode !== 'boolean') throw new Error('INVALID_FAST_MODE');
    const runtimeId = routingRuntimeId(target);
    const peer = runtimeId === PEER_ROUTING_RUNTIME;
    if (peer && !target.modelId?.trim()) throw new Error('INVALID_MODEL_ROUTING');
    const provider = peer ? providers?.find((row) => row.id === target.modelId && isRoutableProvider(row)) : null;
    const model = peer ? provider : runtimes.find((row) => row.instanceId === runtimeId)?.models
      .find((row) => row.id === (target.modelId || 'default'));
    if (target.fastMode === true && (!peer || (provider && !modelSupportsFastMode(provider)))) throw new Error('INVALID_FAST_MODE');
    if (!model) return; // Stale references are kept for recovery.
    if (vision && model.supportsVision !== true) throw new Error('INVALID_MODEL_ROUTING');
    const levels = peer ? modelReasoningLevels(provider) : model.reasoningEffortLevels;
    if (target.reasoningEffort != null && !levels?.includes(target.reasoningEffort)) throw new Error('INVALID_REASONING_EFFORT');
  }

  function writeCompatibleTargets(next, partial, providers, runtimes) {
    const defaultProvider = providers?.find((provider) => isRoutableProvider(provider) && provider.isDefault)
      || providers?.find(isRoutableProvider);
    const isPeer = (target) => routingRuntimeId(target) === PEER_ROUTING_RUNTIME;
    for (const [tier, binding] of Object.entries(partial.tiers ?? {})) {
      if (!binding?.primaryTarget && !binding?.fallbackTargets) continue;
      if (binding.fallbackTargets !== undefined && !Array.isArray(binding.fallbackTargets)) throw new Error('INVALID_MODEL_ROUTING');
      const targets = tierRoutingTargets(binding);
      for (const target of targets) validateTarget(target, providers, runtimes, tier === 'vision');
      const peer = targets.filter(isPeer);
      const preferred = peer[0];
      const { primary, fallbacks, reasoningEffort, fastMode, ...rest } = binding;
      next.tiers[tier] = { ...rest,
        primary: preferred?.modelId || primary || defaultProvider?.id || '',
        fallbacks: [...new Set(peer.slice(1).map((target) => target.modelId))],
        ...(preferred?.reasoningEffort != null ? { reasoningEffort: preferred.reasoningEffort } : {}),
        ...(preferred?.fastMode !== undefined ? { fastMode: preferred.fastMode } : {}),
      };
    }
    for (const [role, setting] of Object.entries(partial.roles ?? {})) {
      if (setting?.mode !== 'fixed' || !setting.target) continue;
      const target = setting.target;
      validateTarget(target, providers, runtimes, role === 'visual_verifier');
      if (isPeerOnlyRoutingRole(role) && !isPeer(target)) throw new Error('INVALID_MODEL_ROUTING');
      next.roles[role] = { ...setting,
        modelProviderId: isPeer(target) ? target.modelId : setting.modelProviderId || defaultProvider?.id || '',
      };
    }
  }

  function updateModelRouting(partial, providers, runtimes = []) {
    const current = isRecord(read().modelRouting) ? read().modelRouting : {};
    const nextPartial = isRecord(partial) ? partial : {};
    const next = { ...current };
    if (isRecord(nextPartial.tiers)) next.tiers = { ...(isRecord(current.tiers) ? current.tiers : {}), ...nextPartial.tiers };
    if (isRecord(nextPartial.roles)) {
      const roles = { ...(isRecord(current.roles) ? current.roles : {}), ...nextPartial.roles };
      for (const [role, setting] of Object.entries(roles)) {
        if (setting === null) delete roles[role];
      }
      next.roles = roles;
    }
    if (typeof nextPartial.verifierPreferDifferentFamily === 'boolean') {
      next.verifierPreferDifferentFamily = nextPartial.verifierPreferDifferentFamily;
    }
    if (Number.isFinite(Number(nextPartial.dailySpendCapUsd)) && Number(nextPartial.dailySpendCapUsd) >= 0) {
      next.dailySpendCapUsd = Number(nextPartial.dailySpendCapUsd);
    }
    if (isRecord(nextPartial.roleSpendCaps)) {
      const caps = { ...(isRecord(current.roleSpendCaps) ? current.roleSpendCaps : {}) };
      for (const [role, amount] of Object.entries(nextPartial.roleSpendCaps)) {
        if (amount == null || amount === '') delete caps[role];
        else if (Number.isFinite(Number(amount)) && Number(amount) >= 0) caps[role] = Number(amount);
      }
      if (Object.keys(caps).length) next.roleSpendCaps = caps;
      else delete next.roleSpendCaps;
    }
    writeCompatibleTargets(next, nextPartial, providers, runtimes);
    for (const binding of Object.values(nextPartial.tiers || {})) {
      if (!isRecord(binding)) throw new Error('INVALID_MODEL_ROUTING');
      if (binding.primaryTarget || binding.fallbackTargets) continue;
      if (binding.reasoningEffort !== undefined && !isModelReasoningEffort(binding.reasoningEffort)) throw new Error('INVALID_REASONING_EFFORT');
      if (binding.fastMode !== undefined && typeof binding.fastMode !== 'boolean') throw new Error('INVALID_FAST_MODE');
      for (const id of [binding.primary, ...(binding.fallbacks || [])]) {
        const provider = providers?.find(item => item.id === id && isRoutableProvider(item));
        if (!provider) continue; // Retain stale references; do not silently replace them.
        if (binding.reasoningEffort !== undefined && !modelReasoningLevels(provider).includes(binding.reasoningEffort)) throw new Error('INVALID_REASONING_EFFORT');
        if (binding.fastMode === true && !modelSupportsFastMode(provider)) throw new Error('INVALID_FAST_MODE');
      }
    }
    for (const [role, setting] of Object.entries(nextPartial.roles || {})) {
      if (setting === null) continue;
      if (setting?.reasoningEffort != null && !isModelReasoningEffort(setting.reasoningEffort)) throw new Error('INVALID_REASONING_EFFORT');
      if (setting?.fastMode !== undefined && typeof setting.fastMode !== 'boolean') throw new Error('INVALID_FAST_MODE');
      if (Array.isArray(providers)) {
        const resolved = resolveRoleRoute({ role, providers, runtimes, routing: next, spentUsd: Number.NaN });
        if (!resolved.ok && resolved.reason === 'reasoning') throw new Error('INVALID_REASONING_EFFORT');
        if (!resolved.ok && resolved.reason === 'fast_mode') throw new Error('INVALID_FAST_MODE');
      }
    }
    if (JSON.stringify(next) === JSON.stringify(current)) return current;
    merge({ modelRouting: next });
    return next;
  }

  function projectRoutingProvider(provider) {
    if (!isRoutableProvider(provider)) return null;
    return projectModelRoutingMenuOption(provider);
  }

  function describeModelRouting(providers = [], runtimes) {
    const list = Array.isArray(providers) ? providers : [];
    const projected = list.map(projectRoutingProvider).filter(Boolean);
    const usable = list.filter((provider) => projected.some((item) => item.id === provider.id));
    const routing = getModelRouting(usable);
    if (runtimes) {
      for (const [tier, binding] of Object.entries(routing.tiers)) {
        if (binding.primaryTarget) continue;
        const [primaryTarget, ...fallbackTargets] = tierRoutingTargets(binding);
        if (primaryTarget) routing.tiers[tier] = { ...binding, primaryTarget, fallbackTargets };
      }
      for (const [role, setting] of Object.entries(routing.roles)) {
        if (setting.mode === 'fixed' && !setting.target && setting.modelProviderId) {
          routing.roles[role] = { ...setting, target: { runtimeId: PEER_ROUTING_RUNTIME,
            modelId: setting.modelProviderId, reasoningEffort: setting.reasoningEffort, fastMode: setting.fastMode } };
        }
      }
    }
    return {
      routing,
      providers: projected,
      singleModel: projected.length <= 1,
      ...(runtimes ? { runtimes: [{
        instanceId: PEER_ROUTING_RUNTIME, manifestId: 'peer', displayName: 'Peer Core',
        kind: 'peer', ready: projected.length > 0, subtitle: 'Peer',
        models: projected.map((model) => ({
          ...model,
          family: usable.find((provider) => provider.id === model.id)?.providerType || model.groupId,
          supportsFastMode: modelSupportsFastMode(model),
        })),
      }, ...runtimes.filter((runtime) => runtime.kind !== 'peer')] } : {}),
    };
  }

  function previewModelRouting(providers = [], { spentByRole = {}, runtimes } = {}) {
    const described = describeModelRouting(providers, runtimes);
    const usable = (Array.isArray(providers) ? providers : []).filter((provider) => (
      described.providers.some((item) => item.id === provider.id)
    ));
    let workerModel;
    const resolutions = [
      'project_agent',
      'session_worker',
      'explorer',
      'verifier',
      'visual_verifier',
      'memory_curator',
      'objective_probe',
      'compactor', 'input_predictor',
    ].map((role) => {
      const resolved = resolveRoleRoute({
        role,
        providers: usable,
        ...(runtimes ? { runtimes, workerModel } : {}),
        routing: read().modelRouting,
        spentUsd: Number(spentByRole?.[role]) || 0,
      });
      if (role === 'session_worker' && resolved.ok) workerModel = {
        ...resolved.selection, runtimeId: routingRuntimeId(resolved.selection),
      };
      const chosenId = resolved.ok ? resolved.selection.modelProviderId : '';
      const chosen = described.providers.find((item) => item.id === chosenId) || null;
      const runtime = resolved.ok ? described.runtimes?.find((entry) => entry.instanceId === routingRuntimeId(resolved.selection)) : undefined;
      const modelId = runtime?.kind === 'peer' ? chosenId : resolved.selection?.modelId;
      const model = runtime?.models.find((entry) => entry.id === modelId);
      return {
        role,
        ...(runtime ? { runtimeId: runtime.instanceId, runtimeName: runtime.displayName, runtimeKind: runtime.kind, manifestId: runtime.manifestId, modelId } : {}),
        ...(resolved.crossSource ? { crossSource: resolved.crossSource } : {}),
        ...(resolved.peerCoreFallback ? { peerCoreFallback: true } : {}),
        ok: resolved.ok === true,
        modelProviderId: chosenId || null,
        reasoningEffort: resolved.ok ? (resolved.selection.reasoningEffort ?? null) : null,
        fastMode: resolved.ok ? resolved.selection.fastMode === true : null,
        label: model?.label || chosen?.label || chosenId || '',
        source: resolved.ok ? (resolved.source || null) : null,
        missing: resolved.ok ? null : (resolved.missing || null),
        reason: resolved.ok ? null : (resolved.reason || null),
        spendExceeded: resolved.spendExceeded === true,
        sameFamilyAsWorker: typeof resolved.sameFamilyAsWorker === 'boolean' ? resolved.sameFamilyAsWorker : null,
      };
    });
    return { ...described, resolutions };
  }

  return Object.freeze({
    get,
    update,
    getDeveloperSettings,
    updateDeveloperSettings,
    resetDeveloperSettings,
    diagnostics: readDiagnostics,
    exportSettings,
    importSettings,
    updateLocale,
    getModelRouting,
    updateModelRouting,
    describeModelRouting,
    previewModelRouting,
  });
}

export function createPermissionGrantService({ createId, now, resolveGrant } = {}) {
  const newId = assertFunction(createId, 'createId');
  const clock = assertFunction(now, 'now');
  const resolve = assertFunction(resolveGrant, 'resolveGrant');

  function decide(payload, granted) {
    const grant = {
      grantId: newId(),
      toolCallId: payload.toolCallId,
      granted,
      duration: granted ? (payload.duration || 'once') : 'denied',
      scope: payload.scope || 'client_session',
      decidedAt: clock().toISOString(),
    };
    resolve(payload.toolCallId, grant);
    return grant;
  }

  return Object.freeze({
    approve: (payload) => decide(payload, true),
    deny: (payload) => decide(payload, false),
  });
}
