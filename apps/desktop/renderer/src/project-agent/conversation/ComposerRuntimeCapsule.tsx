import type { I18nRuntime } from '@peer-agent/i18n';
import type { DirectConversationRuntime, ProjectModelPolicy, RuntimeBinding } from '@peer-agent/protocol';
import type { ProjectInputRecovery } from '@peer-agent/runtime-core';
import { useMemo, useState } from 'react';
import { isEffortLevel, type EffortLevel } from '../../chat/state/preferences';
import { engineState, engineStatus, runtimeReason } from '../../settings/runtimeCatalog';
import {
  bindingForRuntime, runtimeDisplayName, runtimeProtocol, runtimeSelectable, type RuntimeDirectoryEntry,
} from '../../settings/runtimeDirectoryState';
import { configureDiscoveredRuntime, focusRuntimeInstance, probeAvailableRuntimes, probeRuntimeDirectory, useRuntimeDirectory } from '../../settings/useRuntimeDirectory';
import { AcpCatalogNote } from './AcpCatalogNote';
import { findSelectionModel, modelEffortLevels, supportsComposerFastMode } from '../../ui/model-picker/modelSelection';
import { botPanelGroups } from '../BotModelControls';
import { BotModelFeedback } from '../BotModelFeedback';
import { executorKindFromRuntime, type ExecutorKind } from '../ExecutorIcon';
import { botFixedModelPolicy, botInheritModelPolicy, botConfiguredModelSelection } from '../state/botModelControls';
import { botModelPolicyKey } from '../state/botModelState';
import type { BotModelsControlState } from '../state/useBotModels';
import { UnifiedRuntimeModelCapsule } from './UnifiedRuntimeModelCapsule';
import { capsuleEngineListed, engineMcpHint } from './globalPeerEngines';
import { externalEffortLevels, type CapsuleCommit, type CapsuleEngineChoice, type CapsuleModelChoice, type CapsuleModelGroup } from './unifiedRuntimeCapsuleModel';

const ROLE = 'project_agent';

function runtimeModelEfforts(entry: RuntimeDirectoryEntry | undefined, modelId: string | undefined) {
  const probe = entry?.probe;
  return externalEffortLevels(probe?.routingModels?.find(model => model.id === modelId)?.reasoningEffortLevels
    ?? probe?.capabilities?.efforts);
}

function runtimeModels(entry: RuntimeDirectoryEntry | undefined, zh: boolean): CapsuleModelChoice[] {
  const labels = new Map((entry?.probe?.routingModels ?? []).map(model => [model.id, model.label]));
  return [
    { id: ':runtime-default', label: zh ? '引擎默认模型' : 'Engine default model', defaultModel: true },
    ...(entry?.probe?.capabilities?.models ?? []).map(model => ({ id: model, label: labels.get(model) || model })),
  ];
}

function engineSubtitle(entry: RuntimeDirectoryEntry, zh: boolean, showMcpHint: boolean) {
  const ready = engineState(entry) === 'ready';
  const mcp = showMcpHint
    ? engineMcpHint(entry.manifest.category, entry.manifest.capabilities.mcpInjection, zh)
    : '';
  // engineStatus already appends the probed version. A ready row has no status, so the version stays here.
  return [runtimeProtocol[entry.manifest.transport], ready && entry.probe?.version ? `v${entry.probe.version}` : '', ready ? '' : engineStatus(entry, zh), mcp]
    .filter(Boolean)
    .join(' · ');
}

export function ComposerRuntimeCapsule({
  session, directory, threadRuntime, row, binding, runtimeReady, global, generating,
  policy, modelControls, i18n, zh, onPending, onOpenRuntimes, onPersistRuntime,
}: {
  readonly session: ProjectInputRecovery;
  readonly directory: ReturnType<typeof useRuntimeDirectory>;
  readonly threadRuntime?: DirectConversationRuntime | null;
  readonly row?: RuntimeDirectoryEntry;
  readonly binding?: RuntimeBinding;
  readonly runtimeReady: boolean;
  readonly global: boolean;
  readonly generating: boolean;
  readonly policy?: ProjectModelPolicy | null;
  readonly modelControls: BotModelsControlState;
  readonly i18n: I18nRuntime;
  readonly zh: boolean;
  readonly onPending: (pending: boolean) => void;
  readonly onOpenRuntimes?: (trigger?: HTMLElement) => void;
  readonly onPersistRuntime?: (binding: RuntimeBinding) => void | Promise<{ readonly ok: boolean; readonly code?: string } | void>;
}) {
  const [persistError, setPersistError] = useState<string | null>(null);
  const view = modelControls.views.project_agent;
  const isPeer = !binding || binding.kind === 'peer';
  const groups = useMemo(() => botPanelGroups(
    modelControls.models,
    view,
    zh,
    i18n.t('projectAgent.model.defaults'),
    i18n.t('projectAgent.policy.inherit'),
    tier => i18n.t(`modelRouting.tier.${tier}`),
  ), [i18n, modelControls.models, view, zh]);
  const selection = botConfiguredModelSelection(policy, ROLE, modelControls.models, view)
    ?? (view?.resolution.ok ? view.resolution.selection : undefined);
  const peerModel = modelControls.models.find(item => item.id === selection?.modelProviderId);
  const effortValue = selection?.reasoningEffort ?? peerModel?.defaultReasoningEffort;
  const setting = policy?.overrides?.[ROLE];
  const selectedPeerId = !setting ? 'inherit' : setting.mode === 'tier' ? `tier:${setting.tier}` : setting.mode === 'fixed' ? setting.modelProviderId ?? 'inherit' : peerModel?.id ?? 'inherit';
  const peerLabel = setting?.mode === 'tier'
    ? i18n.t(`modelRouting.tier.${setting.tier}`)
    : (peerModel?.label ?? i18n.t('projectAgent.model.unavailable'));
  const peerEffort: EffortLevel = isEffortLevel(effortValue) ? effortValue : 'default';
  const fastMode = setting?.fastMode ?? (view?.resolution.ok ? view.resolution.selection.fastMode === true : false);
  const found = findSelectionModel(groups, selectedPeerId);
  const modelGroups: readonly CapsuleModelGroup[] = isPeer
    ? groups.map(group => ({
      id: group.id,
      label: group.label,
      models: group.models.map(model => ({ id: model.id, label: model.label, disabled: model.disabled })),
    }))
    : [{ id: 'runtime', label: row ? runtimeDisplayName(row, zh) : binding?.instanceId ?? '', models: runtimeModels(row, zh) }];
  const currentId = row?.instance.instanceId ?? binding?.instanceId ?? directory.snapshot?.defaultInstanceId;
  const engines = useMemo(() => directory.entries.filter(entry => {
    const listed = capsuleEngineListed(entry.source, entry.manifest.category);
    return listed || entry.instance.instanceId === currentId;
  }).map((entry): CapsuleEngineChoice => {
    const next = bindingForRuntime(entry);
    const builtin = entry.manifest.category === 'builtin';
    const models = builtin
      ? groups.flatMap(group => group.models.map(model => ({ id: model.id, label: model.label, disabled: model.disabled })))
      : runtimeModels(entry, zh);
    const kind: ExecutorKind = executorKindFromRuntime(next.kind, entry.manifest.id);
    return {
      id: entry.instance.instanceId,
      manifestId: entry.manifest.id,
      name: runtimeDisplayName(entry, zh),
      subtitle: engineSubtitle(entry, zh, global),
      kind,
      ready: engineState(entry) === 'ready',
      selectable: runtimeSelectable(entry),
      modelCount: models.filter(model => !model.disabled).length,
      models,
      searchText: [entry.instance.displayName, entry.manifest.displayName, entry.manifest.id, runtimeProtocol[entry.manifest.transport]].join(' '),
    };
  }), [currentId, directory.entries, global, groups, zh]);
  const current = engines.find(engine => engine.id === currentId);
  const engineName = current?.name ?? (row ? runtimeDisplayName(row, zh) : 'Peer Core');
  const externalDefault = !isPeer && !binding?.model;
  const effortLevels = isPeer ? modelEffortLevels(found?.model) : runtimeModelEfforts(row, binding?.model);
  const externalEffort = isEffortLevel(binding?.effort) && effortLevels.includes(binding.effort) ? binding.effort : 'default';
  const pendingRole = Boolean(modelControls.pending
    && botModelPolicyKey({ overrides: { [ROLE]: modelControls.pending.overrides?.[ROLE] } })
      !== botModelPolicyKey({ overrides: { [ROLE]: policy?.overrides?.[ROLE] } }));
  const feedback = persistError
    ? <span role="alert" className="unified-runtime-error">{persistError}</span>
    : isPeer && (pendingRole || modelControls.readError || !modelControls.loaded || !modelControls.models.length)
      ? <BotModelFeedback state={modelControls} i18n={i18n} showLoading={false} showSaving={false} />
      : undefined;

  async function ensureConfigured(engineId: string) {
    const entry = directory.entries.find(item => item.instance.instanceId === engineId);
    if (!entry) return runtimeReason('RUNTIME_INSTANCE_NOT_FOUND', zh);
    if (entry.source !== 'discovered') return undefined;
    onPending(true);
    try {
      const failure = await configureDiscoveredRuntime(entry);
      return failure ? runtimeReason(failure, zh) : undefined;
    } catch {
      return runtimeReason('peer_core_not_ready', zh);
    } finally {
      onPending(false);
    }
  }

  function changeModel(id: string) {
    if (id === 'inherit') return modelControls.save(botInheritModelPolicy(policy, ROLE));
    if (id.startsWith('tier:')) {
      const tier = id.slice(5) as 'strong' | 'fast' | 'economy' | 'vision';
      return modelControls.save({ ...policy, overrides: { ...policy?.overrides, [ROLE]: { mode: 'tier', tier } } });
    }
    const next = modelControls.models.find(item => item.id === id);
    if (next && view?.eligibleModelIds.includes(id)) return modelControls.save(botFixedModelPolicy(policy, ROLE, next, effortValue, fastMode));
    return undefined;
  }

  async function persistRuntimeSelection(nextBinding: RuntimeBinding): Promise<string | undefined> {
    setPersistError(null);
    const previousOverride = session.getSnapshot?.()?.draft?.runtimeOverride ?? null;
    session.edit({ runtimeOverride: nextBinding });
    const persisted = await onPersistRuntime?.(nextBinding);
    if (persisted && !persisted.ok) {
      const currentOverride = session.getSnapshot?.()?.draft?.runtimeOverride;
      if (currentOverride === undefined || currentOverride === nextBinding) {
        session.edit({ runtimeOverride: previousOverride });
      }
      const fallback = zh
        ? '暂时无法切换执行引擎，请检查引擎状态后重试。'
        : 'Could not switch runtime right now. Check the engine status and try again.';
      return runtimeReason(persisted.code || 'RUNTIME_BINDING_REJECTED', zh, fallback);
    }
    return undefined;
  }

  async function onCommit(action: CapsuleCommit) {
    setPersistError(null);
    if (action.type === 'model') {
      if (isPeer) {
        await changeModel(action.modelId);
        return undefined;
      }
      if (!binding) return undefined;
      const model = action.modelId === ':runtime-default' ? undefined : action.modelId;
      const effort = isEffortLevel(binding.effort) && binding.effort !== 'default'
        && runtimeModelEfforts(row, model).includes(binding.effort) ? binding.effort : undefined;
      const nextBinding: RuntimeBinding = { ...binding, model, effort };
      return persistRuntimeSelection(nextBinding);
    }
    const failure = await ensureConfigured(action.engineId);
    if (failure) return failure;
    const entry = directory.entries.find(item => item.instance.instanceId === action.engineId);
    if (!entry) return runtimeReason('RUNTIME_INSTANCE_NOT_FOUND', zh);
    const next = bindingForRuntime(entry);
    if (next.kind === 'peer') {
      const persistFailure = await persistRuntimeSelection(next);
      if (persistFailure) return persistFailure;
      if (action.modelId) await changeModel(action.modelId);
      return undefined;
    }
    const model = action.modelId && action.modelId !== ':runtime-default' ? action.modelId : undefined;
    const nextBinding: RuntimeBinding = { ...next, ...(model ? { model } : {}) };
    return persistRuntimeSelection(nextBinding);
  }

  return <UnifiedRuntimeModelCapsule
    engines={engines}
    currentEngineId={currentId}
    modelGroups={modelGroups}
    selectedModelId={isPeer ? selectedPeerId : binding?.model ?? ':runtime-default'}
    modelLabel={isPeer ? peerLabel : binding?.model ?? (zh ? '引擎默认模型' : 'Engine default model')}
    externalDefault={externalDefault}
    engineName={engineName}
    kind={current?.kind ?? executorKindFromRuntime(binding?.kind, binding?.acpProductId)}
    effort={isPeer ? peerEffort : externalEffort}
    effortLevels={effortLevels}
    onEffortChange={effortLevels.length > 1 ? (isPeer
      ? level => {
        if (!peerModel || !view?.eligibleModelIds.includes(peerModel.id)) return undefined;
        return modelControls.save(botFixedModelPolicy(policy, ROLE, peerModel, level, fastMode));
      }
      : async level => {
        if (!binding) return undefined;
        const nextBinding: RuntimeBinding = { ...binding, effort: level === 'default' ? undefined : level };
        const persistFailure = await persistRuntimeSelection(nextBinding);
        if (persistFailure) setPersistError(persistFailure);
        return undefined;
      }) : undefined}
    fastMode={fastMode}
    fastAvailable={isPeer && supportsComposerFastMode(found?.model.authMethod)}
    onFastModeChange={isPeer ? enabled => {
      if (!peerModel || !view?.eligibleModelIds.includes(peerModel.id)) return undefined;
      return modelControls.save(botFixedModelPolicy(policy, ROLE, peerModel, effortValue, enabled));
    } : undefined}
    selectionEnabled={runtimeReady && !generating}
    disabled={generating || !threadRuntime}
    busy={isPeer && modelControls.busy}
    zh={zh}
    feedback={feedback}
    modelNotice={!isPeer && row ? <AcpCatalogNote
      entry={row}
      zh={zh}
      onProbe={() => { void probeRuntimeDirectory([row.instance.instanceId]); }}
      onOpenSettings={() => {
        focusRuntimeInstance(row.instance.instanceId);
        onOpenRuntimes?.();
      }}
    /> : undefined}
    onCommit={onCommit}
    onManage={trigger => onOpenRuntimes?.(trigger)}
    onOpened={() => { if (directory.entries.some(entry => entry.manifest.category !== 'builtin')) void probeAvailableRuntimes(); }}
  />;
}
