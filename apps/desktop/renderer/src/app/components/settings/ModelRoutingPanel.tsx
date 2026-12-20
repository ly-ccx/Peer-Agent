import { useEffect, useId, useMemo, useState, type ReactNode } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import {
  PEER_ROUTING_RUNTIME, isModelReasoningEffort, isPeerOnlyRoutingRole, modelSupportsFastMode, tierRoutingTargets,
  type ModelRole, type ModelTier, type RoleSetting, type RoutingRuntimeOption, type RoutingTargetBinding,
} from '@peer-agent/protocol';
import { clientApi } from '../../../clientApi';
import type { ModelRoutingPatch, ModelRoutingPreview, ModelRoutingPreviewRow } from '../../../preload/contracts/bootstrapPreloadApi';
import { probeAvailableRuntimes, useRuntimeDirectory } from '../../../settings/useRuntimeDirectory';
import { Switch } from '../../../ui/boolean-controls';
import { useEditableResource } from '../../../ui/forms/useEditableResource';
import { useUnsavedChanges } from '../../../ui/forms/UnsavedChanges';
import { PeerIcon, type PeerIconName } from '../../../ui/icons';
import { SettingsLoadingSkeleton, SettingsReadErrorCard } from '../../../ui/settings/SettingsLoadingSkeleton';
import { Dropdown } from '../Dropdown';
import { ModelRoutingFeedback } from './ModelRoutingFeedback';
import { RoutingTargetLabel, RoutingTargetPicker, routingEffortLabel } from './RoutingTargetPicker';
import { MODEL_ROLES, MODEL_TIERS, roleTranslationKey, tierTranslationKey } from './modelRoutingPanelState';
import { editRoutingDraft, readRoutingDraft, routingDraftPatch, type RoutingDraft } from './routingDraft';
import { mergeRoutingRuntimes } from './routingRuntimeMerge';
import './model-routing.css';

const TIER_INFO: Record<ModelTier, { icon: PeerIconName; zh: string; en: string }> = {
  strong: { icon: 'agentSpark', zh: '深度推理、复杂编码与关键决策', en: 'Deep reasoning, complex coding and key decisions' },
  fast: { icon: 'bolt', zh: '低延迟交互与快速响应任务', en: 'Low latency and rapid responses' },
  economy: { icon: 'agentLeaf', zh: '轻量后台整理与高性价比调用', en: 'Lightweight work and cost efficiency' },
  vision: { icon: 'image', zh: '识图、界面审查与视觉核验', en: 'Image understanding and visual verification' },
};

const ROLE_INFO: Record<ModelRole, [string, string, string, string]> = {
  project_agent: ['主对话（新会话默认）', 'New conversations', '处理主对话、意图澄清与任务编排', 'Main conversation, clarification and delegation'],
  session_worker: ['子任务执行', 'Task worker', '执行委托的代码修改、命令与交付任务', 'Implements changes and completes delegated tasks'],
  explorer: ['代码与资料探索', 'Code and research explorer', '浏览项目、搜索资料并收集线索', 'Explores the project and gathers information'],
  verifier: ['独立复核', 'Independent verification', '检查执行结果、验证证据与质量', 'Checks results, evidence and quality'],
  visual_verifier: ['视觉核验', 'Visual verification', '核验截图、界面布局与视觉差异', 'Checks screenshots, layouts and visual differences'],
  memory_curator: ['记忆整理', 'Memory curation', '从近期工作提炼可复用的记忆', 'Records reusable knowledge from recent work'],
  compactor: ['上下文压缩', 'Context compaction', '压缩过长的上下文，保留关键信息', 'Condenses long context and preserves key details'],
  objective_probe: ['进度探针', 'Progress probe', '检查目标进展与是否需要跟进', 'Checks progress and identifies follow-ups'],
  input_predictor: ['输入联想', 'Input suggestions', '预测用户可能想继续输入的内容', 'Suggests likely continuations as you type'],
};

const AGENT_ROLES = MODEL_ROLES.filter((role) => !isPeerOnlyRoutingRole(role));
const BACKGROUND_ROLES = MODEL_ROLES.filter(isPeerOnlyRoutingRole);

function resolvedTarget(row?: ModelRoutingPreviewRow): RoutingTargetBinding | undefined {
  if (!row?.ok) return undefined;
  return {
    runtimeId: row.runtimeId || PEER_ROUTING_RUNTIME,
    modelId: row.modelId || row.modelProviderId || undefined,
    reasoningEffort: isModelReasoningEffort(row.reasoningEffort) ? row.reasoningEffort : undefined,
    fastMode: row.fastMode === true,
  };
}

export function ModelRoutingPanel({ i18n }: { readonly i18n: I18nRuntime }) {
  const zh = i18n.locale.startsWith('zh');
  const [preview, setPreview] = useState<ModelRoutingPreview | null>(null);
  const [previewError, setPreviewError] = useState(false);
  const [saveDetail, setSaveDetail] = useState<'modelRouting.fastUnsupported' | 'modelRouting.reasoningInvalid'>();
  const [previewVersion, setPreviewVersion] = useState(0);
  const [backgroundOpen, setBackgroundOpen] = useState(true);
  const preferLabelId = useId();
  const form = useEditableResource<RoutingDraft | null>('settings.model-routing', null, {
    read: async () => readRoutingDraft(await clientApi.modelRoutingGet()),
    write: async (draft, saved) => {
      if (!draft || !saved) throw Error('NOT_LOADED');
      setSaveDetail(undefined);
      try {
        return readRoutingDraft(await clientApi.modelRoutingUpdate(routingDraftPatch(draft, saved)));
      } catch (error) {
        if (String(error).includes('INVALID_FAST_MODE')) setSaveDetail('modelRouting.fastUnsupported');
        if (String(error).includes('INVALID_REASONING_EFFORT')) setSaveDetail('modelRouting.reasoningInvalid');
        throw error;
      }
    },
  });
  const runtimeDirectory = useRuntimeDirectory();
  useEffect(() => {
    void probeAvailableRuntimes();
  }, []);
  useUnsavedChanges({ dirty: form.dirty, busy: form.saving, save: form.save, discard: form.reset });

  const view = form.draft?.view;
  const baseRuntimes: readonly RoutingRuntimeOption[] = useMemo(() => view?.runtimes ?? [{
    instanceId: PEER_ROUTING_RUNTIME, displayName: 'Peer Core', manifestId: 'peer', kind: 'peer',
    subtitle: 'Peer', ready: Boolean(view?.providers.length),
    models: (view?.providers ?? []).map((provider) => ({
      ...provider, family: provider.groupId, supportsFastMode: modelSupportsFastMode(provider),
    })),
  }], [view]);
  const { runtimes, probingIds, probeSignature } = useMemo(
    () => mergeRoutingRuntimes(baseRuntimes, runtimeDirectory.probes, runtimeDirectory.checking),
    [baseRuntimes, runtimeDirectory.probes, runtimeDirectory.checking],
  );
  useEffect(() => {
    if (!form.saved) return;
    let live = true;
    setPreviewError(false);
    void clientApi.modelRoutingPreview().then((result) => {
      if (live) setPreview(result);
    }).catch(() => {
      if (live) setPreviewError(true);
    });
    return () => { live = false; };
  }, [form.saved, previewVersion, probeSignature]);
  const readOnly = form.loading || form.saving;
  const save = (patch: ModelRoutingPatch) => {
    if (!form.draft || readOnly) return;
    form.edit(editRoutingDraft(form.draft, patch));
    void form.save();
  };
  const saveTier = (tier: ModelTier, primaryTarget: RoutingTargetBinding, fallbackTargets: readonly RoutingTargetBinding[]) =>
    save({ tiers: { [tier]: { ...view?.routing.tiers[tier], primaryTarget, fallbackTargets } } });

  return <div className="model-routing-panel settings-flat-page">
    <header className="routing-page-head">
      <div>
        <h1>{i18n.t('modelRouting.title')}</h1>
        <p>{zh
          ? '为每个工作档位和 Agent 角色统一指定「执行引擎 · 对应模型 · 思考力度」。首选不可用时，按备选顺序自动回退。'
          : 'Choose the engine, model and reasoning effort for each tier and role. When a target is unavailable, alternatives are tried in order.'}</p>
      </div>
      <ModelRoutingFeedback i18n={i18n} form={form} previewError={previewError} saveDetail={saveDetail ? i18n.t(saveDetail) : undefined}
        hideInitialLoading={!view} hideInitialReadError={!view}
        onReload={form.reload} onRetry={form.save} onDiscard={form.reset}
        onRetryPreview={() => setPreviewVersion((version) => version + 1)} />
    </header>
    {view ? <>
      <section className="routing-section-block" aria-label={zh ? '档位预设' : 'Tier presets'}>
        <SectionTitle title={zh ? '档位预设' : 'Tier presets'}
          detail={zh ? '单入口同时选择引擎、模型与思考力度；所有跟随该档位的角色实时同步' : 'One picker sets the engine, model and effort for all roles following the tier'} />
        <div className="routing-tier-grid">
          {MODEL_TIERS.map((tier) => {
            const { icon, zh: descriptionZh, en } = TIER_INFO[tier];
            const [primary, ...fallbacks] = tierRoutingTargets(view.routing.tiers[tier]);
            const tierLabel = i18n.t(tierTranslationKey(tier));
            const primaryLabel = zh ? '首选配置' : 'Primary target';
            return <article key={tier} className="routing-tier-card" data-routing-tier={tier}>
              <div className="routing-tier-id">
                <span className="routing-tier-icon"><PeerIcon name={icon} size={15} /></span>
                <div className="routing-tier-name-wrap">
                  <div className="routing-tier-name">{tierLabel}</div>
                  <div className="routing-tier-desc">{zh ? descriptionZh : en}</div>
                </div>
              </div>
              <div className="routing-field-row">
                <span className="routing-field-label">{primaryLabel}</span>
                <RoutingTargetPicker label={`${tierLabel} ${primaryLabel}`} value={primary} runtimes={runtimes} probingIds={probingIds}
                  zh={zh} vision={tier === 'vision'} disabled={readOnly}
                  onSelect={(target) => saveTier(tier, target, fallbacks)} />
              </div>
              <div className="routing-fallback-row">
                <span className="routing-fallback-prefix">{zh ? '备选' : 'Alternatives'}</span>
                {fallbacks.map((target, index) => {
                  const move = (offset: number) => {
                    const next = [...fallbacks];
                    const other = next[index + offset];
                    if (!primary || !other) return;
                    next[index] = other;
                    next[index + offset] = target;
                    saveTier(tier, primary, next);
                  };
                  return <div className="routing-fallback-chip" key={`${target.runtimeId}-${target.modelId}-${index}`}>
                    <RoutingTargetLabel value={target} runtimes={runtimes} zh={zh} />
                    <button type="button" className="routing-chip-btn" disabled={readOnly || index === 0}
                      aria-label={i18n.t('modelRouting.moveUp')} onClick={() => move(-1)}><PeerIcon name="chevronUp" size={11} /></button>
                    <button type="button" className="routing-chip-btn" disabled={readOnly || index === fallbacks.length - 1}
                      aria-label={i18n.t('modelRouting.moveDown')} onClick={() => move(1)}><PeerIcon name="chevronDown" size={11} /></button>
                    <button type="button" className="routing-chip-btn" disabled={readOnly} aria-label={i18n.t('modelRouting.remove')}
                      onClick={() => { if (primary) saveTier(tier, primary, fallbacks.filter((_, i) => i !== index)); }}>
                      <PeerIcon name="close" size={11} />
                    </button>
                  </div>;
                })}
                <RoutingTargetPicker label={i18n.t('modelRouting.addFallback')} runtimes={runtimes} probingIds={probingIds} zh={zh}
                  vision={tier === 'vision'} disabled={readOnly || !primary} variant="add"
                  onSelect={(target) => { if (primary) saveTier(tier, primary, [...fallbacks, target]); }}>
                  <PeerIcon name="plus" size={12} />{i18n.t('modelRouting.addFallback')}
                </RoutingTargetPicker>
              </div>
            </article>;
          })}
        </div>
      </section>
      <section className="routing-section-block" aria-label={zh ? 'Agent 协作角色' : 'Agent roles'}>
        <SectionTitle title={zh ? 'Agent 协作角色' : 'Agent roles'}
          detail={zh ? '为主对话、后台 Worker、探索、复核与视觉核验设定默认配置' : 'Assign connected engines to conversation, execution, exploration and review'} />
        <div className="routing-prefer-strip">
          <div>
            <div id={preferLabelId} className="routing-prefer-copy-title">{zh ? '复核优先不同源' : 'Prefer independent verification'}</div>
            <div className="routing-prefer-copy-desc">{zh
              ? '执行与复核尽量使用不同执行引擎或不同模型家族，减少同源盲区。'
              : 'Prefer a different engine or model family for verification to reduce blind spots.'}</div>
          </div>
          <Switch checked={view.routing.verifierPreferDifferentFamily} disabled={readOnly}
            aria-labelledby={preferLabelId} onCheckedChange={(checked) => save({ verifierPreferDifferentFamily: checked })} />
        </div>
        <div className="routing-role-list">
          {AGENT_ROLES.map((role) => roleRow(role))}
        </div>
      </section>
      <section className="routing-section-block" aria-label={zh ? '内置后台轻量调用' : 'Built-in background calls'}>
        <SectionTitle title={zh ? '内置后台轻量调用' : 'Built-in background calls'}
          detail={zh ? '由 Peer Core 单次直调，不额外启动外部 CLI' : 'Peer Core handles these calls without starting an external CLI'}>
          <button type="button" className="routing-internal-toggle" aria-expanded={backgroundOpen}
            onClick={() => setBackgroundOpen(!backgroundOpen)}>
            {zh ? (backgroundOpen ? '收起 4 项' : '展开 4 项') : (backgroundOpen ? 'Hide 4 roles' : 'Show 4 roles')}
            <PeerIcon name={backgroundOpen ? 'chevronUp' : 'chevronDown'} size={12} />
          </button>
        </SectionTitle>
        {backgroundOpen && <div className="routing-role-list">{BACKGROUND_ROLES.map((role) => roleRow(role))}</div>}
      </section>
    </> : form.readError ? (
      <SettingsReadErrorCard i18n={i18n} onRetry={form.reload} />
    ) : (
      <SettingsLoadingSkeleton variant="routing" label={i18n.t('forms.loading')} />
    )}
  </div>;

  function roleRow(role: ModelRole) {
    const configured = view?.routing.roles[role];
    const inputPredictor = role === 'input_predictor';
    const setting = configured ?? (inputPredictor ? undefined : { mode: 'tier' as const, tier: 'economy' as const });
    const previewMatches = !inputPredictor || JSON.stringify(configured) === JSON.stringify(preview?.routing.roles[role]);
    return <RoutingRoleRow key={role} role={role} i18n={i18n} setting={setting}
      preview={previewMatches ? preview?.resolutions.find((row) => row.role === role) : undefined}
      runtimes={runtimes} probingIds={probingIds} cap={form.draft?.caps[role]} disabled={readOnly}
      onRole={(value) => save({ roles: { [role]: value } })}
      onBudget={(value) => save({ roleSpendCaps: { [role]: value } })} />;
  }
}

function SectionTitle({ title, detail, children }: { title: string; detail: string; children?: ReactNode }) {
  return <header className="routing-section-head">
    <div className="routing-section-head-left">
      <h2 className="routing-section-title">{title}</h2>
      <span className="routing-section-sub">{detail}</span>
    </div>
    {children}
  </header>;
}

function RoutingRoleRow({ role, i18n, setting, preview, runtimes, probingIds, cap, disabled, onRole, onBudget }: {
  role: ModelRole;
  i18n: I18nRuntime;
  setting?: RoleSetting;
  preview?: ModelRoutingPreviewRow;
  runtimes: readonly RoutingRuntimeOption[];
  probingIds?: ReadonlySet<string>;
  cap?: string;
  disabled: boolean;
  onRole: (setting: RoleSetting | null) => void;
  onBudget: (value: number | null) => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  const peerOnly = isPeerOnlyRoutingRole(role);
  const [expanded, setExpanded] = useState(false);
  const [pickingFixed, setPickingFixed] = useState(false);
  const [zhName, enName, zhDescription, enDescription] = ROLE_INFO[role];
  const name = zh ? zhName : enName;
  const optional = role === 'input_predictor';
  const offLabel = zh ? '未启用' : 'Off';
  const summary = setting ? resolvedTarget(preview) : undefined;
  const fixed = setting?.mode === 'fixed' ? setting.target ?? {
    modelId: setting.modelProviderId, reasoningEffort: setting.reasoningEffort, fastMode: setting.fastMode,
  } : undefined;
  const savedAutoPool = setting?.mode === 'auto' ? setting.pool : setting?.savedAutoPool;
  const modeValue = pickingFixed ? 'fixed' : setting?.mode === 'tier' ? setting.tier : setting?.mode ?? 'off';
  const scopeName = peerOnly ? (zh ? '指定 Peer Core 模型' : 'Fixed Peer Core model') : (zh ? '指定配置' : 'Fixed target');
  const options = [
    ...(optional ? [{ value: 'off', label: offLabel }] : []),
    ...MODEL_TIERS.filter((tier) => optional || !peerOnly || tier !== 'vision').map((tier) => ({
      value: tier, label: zh ? `跟随「${i18n.t(tierTranslationKey(tier))}」档` : `Follow ${i18n.t(tierTranslationKey(tier))}`,
    })),
    { value: 'fixed', label: scopeName },
    ...(savedAutoPool ? [{ value: 'auto', label: i18n.t('modelRouting.mode.auto') }] : []),
  ];
  const crossSource = preview?.crossSource;
  const status = crossSource === 'engine' ? (zh ? '已跨引擎复核' : 'Cross-engine')
    : crossSource === 'family' ? (zh ? '已跨家族复核' : 'Cross-family')
      : crossSource === 'same' ? (zh ? '与执行同源 · 将自动优先备选' : 'Same source · prefers alternatives')
        : preview?.peerCoreFallback ? (zh ? '自动回退至 Peer Core' : 'Peer Core fallback') : '';

  return <div className={`routing-role-row${expanded ? ' is-expanded' : ''}`}>
    <div className="routing-role-main">
      <div>
        <div className="routing-role-title-line">
          <span className="routing-role-name">{name}</span>
          {status ? <span className={`routing-role-note-dot ${crossSource === 'same' ? 'warn' : 'ok'}`}>
            <PeerIcon name="statusDot" size={6} />{status}
          </span> : null}
        </div>
        <div className="routing-role-desc">{zh ? zhDescription : enDescription}</div>
      </div>
      <Dropdown value={modeValue} options={options} disabled={disabled} className="routing-role-mode"
        ariaLabel={i18n.t(roleTranslationKey(role) ?? 'modelRouting.modeLabel')}
        onChange={(value) => {
          setPickingFixed(value === 'fixed' && setting?.mode !== 'fixed');
          if (value === 'off' && setting) onRole(null);
          if (MODEL_TIERS.includes(value as ModelTier)) onRole({
            mode: 'tier', tier: value as ModelTier,
            reasoningEffort: setting?.reasoningEffort, fastMode: setting?.fastMode, savedAutoPool,
          });
          if (value === 'auto' && savedAutoPool && setting?.mode !== 'auto') onRole({ mode: 'auto', pool: savedAutoPool });
        }} />
      <div className="routing-resolved-readout">
        {fixed || pickingFixed ? <RoutingTargetPicker label={`${name} · ${scopeName}`}
          variant="resolved" value={fixed ?? summary} runtimes={runtimes} probingIds={probingIds} zh={zh}
          peerOnly={peerOnly} vision={role === 'visual_verifier'} disabled={disabled}
          onSelect={(target) => { setPickingFixed(false); onRole({ mode: 'fixed', target, savedAutoPool }); }} />
          : summary ? <span className="routing-resolved-pill">
            <RoutingTargetLabel value={summary} runtimes={runtimes} zh={zh} resolvedLabel={preview?.label} />
          </span> : <span className="routing-resolved-empty" title={setting ? preview?.missing ?? undefined : undefined}>
            {!setting ? offLabel : preview ? i18n.t('modelRouting.unresolved') : i18n.t('forms.loading')}
          </span>}
      </div>
      <button className="routing-expand-btn" type="button" aria-expanded={expanded}
        aria-label={zh ? `${name}高级设置` : `Advanced settings for ${name}`} onClick={() => setExpanded(!expanded)}>
        <PeerIcon name="chevronDown" size={13} />
      </button>
    </div>
    {expanded ? <div className="routing-role-extra">
      <label className="routing-extra-field">
        <span className="routing-extra-label">{i18n.t('modelRouting.spendCap')}</span>
        <span className="routing-budget-input">
          <span aria-hidden="true">$</span>
          <input type="number" min="0" step="0.01" key={cap} defaultValue={cap ?? ''} disabled={disabled}
            onBlur={(event) => {
              const value = event.target.value.trim();
              if (value === (cap ?? '') || !event.target.validity.valid) return;
              onBudget(value === '' ? null : Number(value));
            }} />
        </span>
      </label>
      {setting?.mode === 'auto' ? <>
        <Dropdown
          className="routing-role-mode" value="" triggerLabel={i18n.t('modelRouting.pool')} selectedValues={setting.pool}
          options={(runtimes.find((runtime) => runtime.kind === 'peer')?.models ?? []).map((model) => ({ value: model.id, label: model.label }))}
          disabled={disabled} ariaLabel={i18n.t('modelRouting.pool')} onChange={(id) => onRole({
            ...setting, pool: setting.pool.includes(id) ? setting.pool.filter((entry) => entry !== id) : [...setting.pool, id],
          })} />
        <span>{setting.pool.join(' / ')}</span>
      </> : null}
      {setting && setting.mode !== 'fixed' && (setting.reasoningEffort !== undefined || setting.fastMode !== undefined)
        ? <button className="routing-ghost-btn" type="button" disabled={disabled} onClick={() => {
          const { reasoningEffort: _effort, fastMode: _fast, ...next } = setting;
          onRole(next);
        }}>{setting.reasoningEffort ? routingEffortLabel(setting.reasoningEffort, zh) : i18n.t('modelRouting.inheritedValue')} · {zh ? '清除角色覆盖' : 'Clear role override'}</button> : null}
    </div> : null}
  </div>;
}
