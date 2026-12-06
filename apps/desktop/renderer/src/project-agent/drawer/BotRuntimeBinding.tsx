import { useEffect, useState, type ReactNode } from 'react';
import { isGlobalBotProfile, type BotProfile, type RuntimeBinding } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { RuntimeModelPicker } from '../RuntimeModelPicker';
import { RuntimeEnginePicker } from '../RuntimeEnginePicker';
import { engineStatus, runtimeReason } from '../../settings/runtimeCatalog';
import { configureDiscoveredRuntime, probeAvailableRuntimes, useRuntimeDirectory } from '../../settings/useRuntimeDirectory';
import { bindingForRuntime, findRuntime, runtimeDisplayName, runtimeSelectable, type RuntimeDirectoryEntry } from '../../settings/runtimeDirectoryState';

export function BotRuntimeBinding({ profile, zh, busy, onProfile, children }: {
  profile: BotProfile; zh: boolean; busy: boolean; onProfile: (value: BotProfile) => void; children: ReactNode;
}) {
  const [draft, setDraft] = useState<RuntimeBinding | null | undefined>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const directory = useRuntimeDirectory();
  const binding = draft === undefined ? profile.runtimeBinding : draft;
  const global = isGlobalBotProfile(profile);
  const defaultId = global ? 'peer-builtin' : directory.snapshot?.defaultInstanceId;
  const row = findRuntime(directory.entries, binding ?? undefined, defaultId);
  const kind = binding?.kind ?? (row ? bindingForRuntime(row).kind : 'peer');
  useEffect(() => { if (!global) void probeAvailableRuntimes(); }, [global]);
  const disabled = busy || saving;
  async function save(value: RuntimeBinding | null, entry?: RuntimeDirectoryEntry) {
    if (disabled) return;
    setDraft(value);
    setSaving(true);
    setError('');
    try {
      if (entry) {
        const failure = await configureDiscoveredRuntime(entry);
        if (failure) { setError(failure); return; }
      }
      const result = await clientApi.projectAgentUpdateProfile({ workspaceId: profile.workspaceId, runtimeBinding: value });
      if (!result.ok || !result.profile) { setError(result.code || 'runtime_save_failed'); return; }
      onProfile(result.profile);
      setDraft(undefined);
    } catch { setError('peer_core_not_ready'); }
    finally { setDraft(undefined); setSaving(false); }
  }
  return <>
    <div className="bot-settings-row bot-runtime-binding-row" aria-busy={saving}>
      <div>{zh ? '新对话默认引擎' : 'Default engine for new chats'}
        <p>{zh ? '仅用于后续新建的对话与缺省派单，不影响已开始的对话。'
          : 'Applies to future chats and default dispatches. Existing chats keep their engine.'}</p>
        <p>{row ? `${runtimeDisplayName(row, zh)} · ${engineStatus(row, zh, directory.checking.has(row.instance.instanceId))}`
          : binding ? runtimeReason('RUNTIME_INSTANCE_NOT_FOUND', zh) : (zh ? '读取全局默认引擎…' : 'Loading global default engine…')}</p></div>
      <RuntimeEnginePicker entries={global ? directory.entries.filter(row => row.manifest.category === 'builtin') : directory.entries} defaultId={defaultId} selected={row} zh={zh}
        pending={disabled} followDefault={{ selected: !binding, select: () => void save(null), builtin: global }}
        onSelect={entry => void save(bindingForRuntime(entry), entry)} />
    </div>
    {kind === 'peer' ? children : row && <div className="bot-settings-row bot-model-settings-row">
      <span>{zh ? '模型与强度' : 'Model and effort'}</span>
      <RuntimeModelPicker binding={binding ?? bindingForRuntime(row)} name={runtimeDisplayName(row, zh)}
        capabilities={row.probe?.capabilities} zh={zh} saving={saving}
        disabled={disabled || global || !runtimeSelectable(row) || !binding} onChange={save} />
    </div>}
    {error && <div className="bot-runtime-rejection" role="alert"><p>{runtimeReason(error, zh)}</p>
</div>}
  </>;
}
