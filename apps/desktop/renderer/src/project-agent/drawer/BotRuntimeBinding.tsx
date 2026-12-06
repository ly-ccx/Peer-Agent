import { useState, type ReactNode } from 'react';
import type { BotProfile, RuntimeBinding, RuntimeKind } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { Dropdown } from '../../app/components/Dropdown';
import { ModelPicker } from '../../ui/model-picker/ModelPicker';
import { selectionGroupsFromItems } from '../../ui/model-picker/modelSelection';
import { isEffortLevel } from '../../chat/state/preferences';
import { ExecutorIcon, executorKindFromRuntime } from '../ExecutorIcon';
import { engineLabel, engineState, engineSummary, probeRuntime, runtimeReason, useRuntimeObservations } from '../../settings/runtimeCatalog';

export function BotRuntimeBinding({ profile, zh, busy, onProfile, children }: {
  profile: BotProfile; zh: boolean; busy: boolean; onProfile: (value: BotProfile) => void; children: ReactNode;
}) {
  const [draft, setDraft] = useState<RuntimeBinding | null | undefined>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const observations = useRuntimeObservations();
  const binding = draft === undefined ? profile.runtimeBinding : draft;
  const kind = binding?.kind ?? 'peer';
  const capabilities = observations[kind]?.result?.capabilities;
  const disabled = busy || saving;
  async function save(value: RuntimeBinding | null) {
    if (disabled) return;
    setDraft(value);
    setSaving(true);
    setError('');
    try {
      const result = await clientApi.projectAgentUpdateProfile({ workspaceId: profile.workspaceId, runtimeBinding: value });
      if (!result.ok || !result.profile) { setError(result.code || 'runtime_save_failed'); return; }
      onProfile(result.profile);
      setDraft(undefined);
    } catch { setError('peer_core_not_ready'); }
    finally { setSaving(false); }
  }
  const kinds: RuntimeKind[] = ['peer', 'codex', 'claude_code'];
  if (kind === 'acp') kinds.push(kind);
  return <>
    <div className="bot-settings-row bot-runtime-binding-row" aria-busy={saving}>
      <div>{zh ? '执行引擎' : 'Execution engine'}<p>{kind === 'peer' ? (zh ? '使用 Peer 内置渠道与完整治理能力' : 'Uses Peer built-in channels and full governance')
        : engineSummary(observations[kind], zh)}</p></div>
      <Dropdown className="bot-composer-runtime-picker" value={kind} disabled={disabled} ariaLabel={zh ? '执行引擎' : 'Execution engine'}
        options={kinds.map(k => ({
          value: k,
          label: k === 'peer' ? (zh ? 'Peer 内置引擎（默认）' : 'Peer Built-in (Default)')
            : engineLabel(k, zh),
          icon: <ExecutorIcon kind={executorKindFromRuntime(k)} size={14} />,
          description: k === 'peer' ? undefined : engineSummary(observations[k], zh),
          disabled: k !== 'peer' && engineState(observations[k]) !== 'ready',
        }))}
        footerAction={{
          label: zh ? '重新检测引擎' : 'Probe engines again',
          disabled: kinds.some(k => observations[k]?.busy),
          onSelect: () => { for (const k of kinds) void probeRuntime(k); },
        }}
        onChange={k => { const next = kinds.find(item => item === k); if (next) void save(next === 'peer' ? null : { kind: next }); }} />
    </div>
    {kind === 'peer' ? children : <div className="bot-settings-row bot-model-settings-row">
      <span>{zh ? '模型与强度' : 'Model and effort'}</span>
      <ModelPicker variant="field" isZh={zh} busy={saving} selectionDisabled={disabled}
        groups={selectionGroupsFromItems((capabilities?.models ?? []).map(model => ({ value: model, label: model, group: engineLabel(kind, zh),
          supportsReasoning: !!capabilities?.efforts.length, reasoningEffortLevels: capabilities?.efforts })))}
        label={binding?.model || engineLabel(kind, zh)} selectedModelId={binding?.model}
        emptyLabel={zh ? '尚无引擎报告的模型' : 'No models reported by this engine'}
        ariaLabel={zh ? '引擎模型' : 'Engine model'} effort={isEffortLevel(binding?.effort) ? binding.effort : 'default'}
        onSelectModel={model => save({ ...binding, kind, model })}
        onEffortChange={effort => save({ ...binding, kind, effort: effort === 'default' ? undefined : effort })} />
    </div>}
    {error && <div className="bot-runtime-rejection" role="alert"><p>{runtimeReason(error, zh)} <code>{error}</code></p>
      <button type="button" className="ui-button" onClick={() => { setDraft(undefined); setError(''); }}>{zh ? '恢复已保存配置' : 'Revert to saved'}</button></div>}
  </>;
}
