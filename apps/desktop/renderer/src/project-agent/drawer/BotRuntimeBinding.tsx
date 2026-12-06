import { useEffect, useState, type ReactNode } from 'react';
import type { BotProfile, RuntimeBinding, RuntimeKind } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { Dropdown } from '../../app/components/Dropdown';
import { RuntimeModelPicker } from '../RuntimeModelPicker';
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
  useEffect(() => {
    if (!observations.codex) void probeRuntime('codex');
    if (kind !== 'peer' && !observations[kind]) void probeRuntime(kind);
  }, [kind, observations]);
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
      <RuntimeModelPicker binding={binding ?? { kind }} zh={zh} saving={saving} disabled={disabled} onChange={save} />
    </div>}
    {error && <div className="bot-runtime-rejection" role="alert"><p>{runtimeReason(error, zh)} <code>{error}</code></p>
      <button type="button" className="ui-button" onClick={() => { setDraft(undefined); setError(''); }}>{zh ? '恢复已保存配置' : 'Revert to saved'}</button></div>}
  </>;
}
