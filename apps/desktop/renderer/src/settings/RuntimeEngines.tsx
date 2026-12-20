import { useCallback, useEffect, useRef, useState } from 'react';
import type { RuntimeInstanceSettings, RuntimeInstanceWriteReceipt, RuntimePoolStatus } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Overlay } from '../app/components/Overlay';
import { clientApi } from '../clientApi';
import { ExecutorIcon, executorKindFromRuntime } from '../project-agent/ExecutorIcon';
import { PeerIcon } from '../ui/icons';
import { SettingsLoadingSkeleton } from '../ui/settings/SettingsLoadingSkeleton';
import { acpCatalogNotice, engineDetails, engineState, quotaSourceLabel, runtimeReason } from './runtimeCatalog';
import { AddRuntimeWizard } from './AddRuntimeWizard';
import {
  RuntimeDetailMenu, RuntimeEngineDetail, RuntimeStatus, runtimeCliMissing, runtimeOffersManagedInstall,
  type RuntimeDetailMenuItem,
} from './RuntimeEngineDetail';
import { RuntimeEditorDialog, type RuntimeEditor } from './RuntimeEngineDialogs';
import { bindingForRuntime, newRuntimeInstance, presetRuntimeId, runtimeDisplayName, runtimeProtocol, runtimeSelectable, type RuntimeDirectoryEntry } from './runtimeDirectoryState';
import { probeAvailableRuntimes, probeRuntimeDirectory, refreshAfterRuntimeWrite, useRuntimeDirectory, useRuntimeInstanceFocus } from './useRuntimeDirectory';
import './runtime-engines.css';

function useRuntimePool() {
  const [pool, setPool] = useState<RuntimePoolStatus>();
  const [poolError, setPoolError] = useState(false);
  const epoch = useRef(0);
  const mounted = useRef(false);
  const refreshPool = useCallback(async () => {
    if (!mounted.current) return;
    const request = ++epoch.current;
    try {
      const result = await clientApi.runtimePoolStatus();
      if (mounted.current && request === epoch.current) { setPool(result); setPoolError(false); }
    } catch {
      if (mounted.current && request === epoch.current) setPoolError(true);
    }
  }, []);
  useEffect(() => {
    mounted.current = true;
    void refreshPool();
    const unsubscribe = clientApi.onProjectAgentConversationChanged(() => { void refreshPool(); });
    window.addEventListener('focus', refreshPool);
    return () => {
      mounted.current = false;
      epoch.current += 1;
      unsubscribe();
      window.removeEventListener('focus', refreshPool);
    };
  }, [refreshPool]);
  return { pool, poolError, refreshPool };
}

function RuntimeDetailActions({ entry, zh, busy, onProbe, onEdit, onClone, onInstall, onDelete }: {
  entry: RuntimeDirectoryEntry; zh: boolean; busy: boolean;
  onProbe: () => void; onEdit: () => void; onClone: () => void; onInstall: () => void; onDelete: () => void;
}) {
  const oneClick = runtimeOffersManagedInstall(entry);
  const probeLabel = zh ? '重新检测' : 'Re-check';
  const items: RuntimeDetailMenuItem[] = [];
  if (entry.manifest.category !== 'builtin') {
    if (oneClick) items.push({ key: 'probe', label: probeLabel, disabled: busy, onSelect: onProbe });
    items.push({ key: 'edit', label: zh ? '编辑配置' : 'Edit configuration', onSelect: onEdit });
    items.push({ key: 'clone', label: zh ? '克隆账号' : 'Clone account', onSelect: onClone });
    if (entry.source === 'configured') items.push({
      key: 'delete', label: zh ? '删除实例' : 'Delete instance', danger: true, separatorBefore: true, onSelect: onDelete,
    });
  }
  return <>
    {oneClick
      ? <button type="button" className="runtime-detail-primary" onClick={onInstall}>{zh ? '一键安装' : 'Install'}</button>
      : <button type="button" className="runtime-detail-probe" disabled={busy} onClick={onProbe}>{probeLabel}</button>}
    <RuntimeDetailMenu zh={zh} items={items} />
  </>;
}

export function RuntimeEngines({ i18n, modelCount, onOpenProviders }: {
  i18n: I18nRuntime; modelCount: number; onOpenProviders: () => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  const { snapshot, manifests, entries, checking, error } = useRuntimeDirectory();
  const { pool, poolError, refreshPool } = useRuntimePool();
  const [selectedId, setSelectedId] = useState('');
  const selectInstance = useCallback((id: string) => setSelectedId(id), []);
  useRuntimeInstanceFocus(selectInstance);
  const [catalogOpen, setCatalogOpen] = useState(false);
  const [wizardPreset, setWizardPreset] = useState<RuntimeDirectoryEntry>();
  const [editor, setEditor] = useState<RuntimeEditor>();
  const [deletion, setDeletion] = useState<{ row: RuntimeDirectoryEntry; revision: number }>();
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ text: string; code?: string }>();
  const writing = useRef(false);
  const addTrigger = useRef<HTMLButtonElement>(null);

  useEffect(() => { void probeAvailableRuntimes(); }, []);

  const rows = entries.filter(row => row.source !== 'catalog' || row.manifest.category === 'native_cli');
  const primaryRows = rows.filter(row => row.instance.instanceId === presetRuntimeId(row.manifest));
  const cloneRows = rows.filter(row => row.instance.instanceId !== presetRuntimeId(row.manifest));
  const visibleRows = [...primaryRows.filter(row => row.source !== 'catalog'), ...cloneRows,
    ...primaryRows.filter(row => row.source === 'catalog')];
  const selected = rows.find(row => row.instance.instanceId === selectedId)
    ?? rows.find(row => row.instance.instanceId === snapshot?.defaultInstanceId) ?? rows[0];
  const defaultId = snapshot?.defaultInstanceId;
  const slots = pool?.slots ?? [];
  const idle = slots.filter(slot => slot.state === 'idle').length;
  const activeTurns = slots.reduce((total, slot) => total + slot.activeTurns, 0);
  const catalogRows = manifests.flatMap(manifest => {
    const row = entries.find(entry => entry.instance.instanceId === presetRuntimeId(manifest))
      ?? entries.find(entry => entry.manifest.id === manifest.id);
    return row ? [row] : [];
  });

  async function action(operation: () => Promise<void>) {
    if (writing.current) return;
    writing.current = true;
    setBusy(true);
    setFeedback(undefined);
    try {
      await operation();
    } catch {
      setFeedback({ text: runtimeReason('peer_core_not_ready', zh), code: 'peer_core_not_ready' });
    } finally {
      writing.current = false;
      setBusy(false);
    }
  }
  async function mutation<T>(result: RuntimeInstanceWriteReceipt<T>) {
    if (result.ok) return result.value;
    const reason = runtimeReason(result.code, zh);
    setFeedback({ code: result.code, text: result.admissionCode
      ? `${reason} ${runtimeReason(result.admissionCode, zh)}` : reason });
    return undefined;
  }
  async function save(settings: RuntimeInstanceSettings, expectedRevision: number, setDefault = false) {
    const receipt = await mutation(await clientApi.runtimeInstancesUpsert({ instance: settings, expectedRevision }));
    if (!receipt) return;
    setSelectedId(receipt.instance.instanceId);
    setEditor(undefined);
    setCatalogOpen(false);
    setFeedback({ text: zh ? '已保存实例。' : 'Instance saved.' });
    await refreshAfterRuntimeWrite();
    await Promise.all([probeRuntimeDirectory([receipt.instance.instanceId]), refreshPool()]);
    if (setDefault) await setGlobalDefault(receipt.instance.instanceId, receipt.revision);
  }
  async function setGlobalDefault(instanceId: string, expectedRevision: number) {
    const receipt = await mutation(await clientApi.runtimeInstancesSetDefault({ instanceId, expectedRevision }));
    if (!receipt) return;
    setFeedback({ text: zh ? '已保存新对话默认引擎。' : 'Default engine for new chats saved.' });
    await refreshAfterRuntimeWrite();
    await probeAvailableRuntimes();
  }
  function openCatalog() {
    setFeedback(undefined);
    setWizardPreset(undefined);
    setCatalogOpen(true);
  }
  function openInstall(entry: RuntimeDirectoryEntry) {
    setFeedback(undefined);
    setWizardPreset(entry);
    setCatalogOpen(true);
  }
  function openEditor(mode: RuntimeEditor['mode'], entry: RuntimeDirectoryEntry) {
    if (!snapshot) return;
    const instance = entry.instance;
    const initial = mode === 'clone' ? {
      ...newRuntimeInstance(entry.manifest, `account-${crypto.randomUUID()}`),
      displayName: `${instance.displayName} · ${zh ? '备用账号' : 'Alternate account'}`,
      binaryPath: instance.binaryPath, authMode: instance.authMode, launchArgs: instance.launchArgs,
      idleReleaseMinutes: instance.idleReleaseMinutes,
    } : mode === 'connect' ? newRuntimeInstance(entry.manifest) : instanceSettings(instance);
    setFeedback(undefined);
    setEditor({ mode, initial, manifest: entry.manifest, revision: snapshot.revision });
  }
  async function reloadEditor(draft: RuntimeInstanceSettings) {
    if (!editor) return;
    const latest = await refreshAfterRuntimeWrite();
    if (latest.error || !latest.snapshot) {
      setFeedback({ text: runtimeReason('peer_core_not_ready', zh), code: 'RUNTIME_INSTANCE_REVISION_CONFLICT' });
      return;
    }
    const stored = latest.snapshot.instances.find(instance => instance.instanceId === draft.instanceId);
    if (editor.mode === 'edit' && !stored || editor.mode !== 'edit' && stored) {
      setEditor(undefined);
      setFeedback({ code: 'RUNTIME_INSTANCE_REVISION_CONFLICT', text: runtimeReason(
        stored ? 'RUNTIME_INSTANCE_REVISION_CONFLICT' : 'RUNTIME_INSTANCE_NOT_FOUND', zh,
      ) });
      return;
    }
    setEditor({ ...editor, revision: latest.snapshot.revision, initial: stored ? instanceSettings(stored) : draft });
    setFeedback(undefined);
  }
  function instanceSettings(instance: RuntimeInstanceSettings): RuntimeInstanceSettings {
    const { instanceId, manifestId, displayName, enabled, authMode, binaryPath, configDir, launchArgs, idleReleaseMinutes } = instance;
    return { instanceId, manifestId, displayName, enabled, authMode, binaryPath, configDir, launchArgs, idleReleaseMinutes };
  }
  function poolLabel(entry: RuntimeDirectoryEntry) {
    const slot = slots.find(item => item.instanceId === entry.instance.instanceId);
    if (!slot) return undefined;
    if (slot.state === 'busy') return zh ? '运行中' : 'Running';
    if (slot.expiresAtMs == null) return zh ? '1 个空闲进程' : '1 idle process';
    const minutes = Math.max(0, Math.ceil((slot.expiresAtMs - Date.now()) / 60000));
    return zh ? `1 个空闲进程 · ${minutes} 分钟后回收` : `1 idle process · releases in ${minutes} min`;
  }
  return <article className="general-panel settings-flat-page llm-runtime-engines">
    <header className="runtime-center-header">
      <div className="frost-page-heading"><h1>{i18n.t('settings.runtimes')}</h1>
        <p>{zh ? '管理运行回合的本机引擎。Peer Core 使用你已连接的模型服务。' : 'Manage local engines that run turns. Peer Core uses your connected model providers.'}</p>
        <p className="runtime-default-hint">{zh ? '仅用于后续新建的对话与缺省派单，不影响已开始的对话。'
          : 'Applies to future chats and default dispatches. Existing chats keep their engine.'}</p></div>
      <div className="runtime-actions runtime-header-actions">
        <button type="button" className="ui-button is-ghost" disabled={!snapshot || !!checking.size || busy}
          onClick={() => void Promise.all([probeRuntimeDirectory(rows.filter(row => row.source !== 'catalog').map(row => row.instance.instanceId), true), refreshPool()])}>
          {zh ? '检测全部' : 'Probe all'}
        </button>
        <button type="button" className="ui-button is-ghost" disabled={!idle || busy} onClick={() => void action(async () => {
          const receipt = await clientApi.runtimePoolRelease({ all: true });
          setFeedback({ text: zh ? `已释放 ${receipt.releasedCount} 个空闲进程，跳过 ${receipt.skippedBusyCount} 个运行中的实例。`
            : `Released ${receipt.releasedCount} idle processes. Skipped ${receipt.skippedBusyCount} busy instances.` });
          await refreshPool();
        })}>{zh ? '释放空闲进程' : 'Release idle processes'}</button>
        <button type="button" className="ui-button is-primary" ref={addTrigger} aria-haspopup="dialog" disabled={!snapshot || busy}
          onClick={openCatalog}><PeerIcon name="plus" size={13} />{zh ? '接入引擎' : 'Add engine'}</button>
      </div>
    </header>
    <div className="runtime-pool-strip" role="status">
      {poolError ? runtimeReason('runtime_pool_unavailable', zh) : !pool ? (zh ? '正在读取运行池…' : 'Reading process pool…')
        : zh ? `运行池 · ${slots.length} 个受管进程 · ${idle} 个空闲 · ${activeTurns} 个运行中回合`
          : `Process pool · ${slots.length} managed · ${idle} idle · ${activeTurns} running turns`}
      {poolError && <button type="button" className="ui-button is-ghost" onClick={() => void refreshPool()}>{zh ? '重试' : 'Retry'}</button>}
    </div>
    {!snapshot && !error && <SettingsLoadingSkeleton variant="engines" label={i18n.t('forms.loading')} />}
    {error && <div role="alert" className="runtime-feedback">{runtimeReason(error, zh)}
      <button type="button" className="ui-button is-ghost" onClick={() => void probeAvailableRuntimes()}>{zh ? '重试' : 'Retry'}</button></div>}
    {feedback && !editor && <div role={feedback.code ? 'alert' : 'status'} className="runtime-feedback">{feedback.text}
      {feedback.code === 'RUNTIME_INSTANCE_REVISION_CONFLICT' && <button type="button" className="ui-button is-ghost"
        onClick={() => void action(async () => { await refreshAfterRuntimeWrite(); })}>{zh ? '重载最新配置' : 'Reload latest configuration'}</button>}
    </div>}
    {selected && snapshot && <div className="runtime-grid">
      <section className="llm-runtime-list" aria-label={i18n.t('settings.runtimes.instances')}>
        <h2>{i18n.t('settings.runtimes.instances')}</h2>
        {visibleRows.map(row => {
          const id = row.instance.instanceId;
          const binding = bindingForRuntime(row);
          const quota = row.probe?.capabilities && quotaSourceLabel(row.probe.capabilities.quotaSource, zh);
          const summary = row.manifest.category === 'builtin'
            ? (zh ? `已连接 ${modelCount} 个模型` : `${modelCount} connected models`)
            : poolLabel(row) ?? quota;
          return <button key={id} type="button" className="llm-runtime-card" data-runtime-instance={id}
            aria-pressed={id === selected.instance.instanceId} onClick={() => setSelectedId(id)}>
            <span className="llm-runtime-tile"><ExecutorIcon size={16} manifestId={row.manifest.id} kind={executorKindFromRuntime(binding.kind, row.manifest.icon)} /></span>
            <span className="llm-runtime-copy">
              <span><strong>{runtimeDisplayName(row, zh)}</strong>{id === defaultId && <small className="runtime-default">{zh ? '新对话默认引擎' : 'Default engine for new chats'}</small>}</span>
              <small className="llm-runtime-meta"><RuntimeStatus entry={row} zh={zh} checking={checking.has(id)} /><span className="llm-runtime-protocol">{runtimeProtocol[row.manifest.transport]}</span></small>
              {summary && <small>{summary}</small>}
            </span>
          </button>;
        })}
      </section>
      <RuntimeEngineDetail key={selected.instance.instanceId} entry={selected} zh={zh} isDefault={selected.instance.instanceId === defaultId}
        checking={checking.has(selected.instance.instanceId)} modelCount={modelCount}
        onOpenProviders={onOpenProviders}
        onChoosePath={runtimeCliMissing(selected) || engineState(selected) === 'needsLogin' || acpCatalogNotice(selected) === 'failed' ? () => openEditor(selected.source === 'configured' ? 'edit' : 'connect', selected) : undefined}
        onProbe={() => { void Promise.all([probeRuntimeDirectory([selected.instance.instanceId]), refreshPool()]); }}
        globalDefault={<button type="button" className="runtime-stat-action" disabled={busy || !runtimeSelectable(selected) || checking.has(selected.instance.instanceId)}
          title={engineDetails(selected, zh)}
          onClick={() => void action(() => selected.source === 'discovered'
            ? save(instanceSettings(selected.instance), snapshot.revision, true)
            : setGlobalDefault(selected.instance.instanceId, snapshot.revision))}>{zh ? '设为新对话默认' : 'Set as default for new chats'}</button>}
        actions={<RuntimeDetailActions entry={selected} zh={zh} busy={checking.has(selected.instance.instanceId)}
          onProbe={() => { void Promise.all([probeRuntimeDirectory([selected.instance.instanceId]), refreshPool()]); }}
          onEdit={() => openEditor(selected.source === 'configured' ? 'edit' : 'connect', selected)}
          onClone={() => openEditor('clone', selected)}
          onInstall={() => openInstall(selected)}
          onDelete={() => setDeletion({ row: selected, revision: snapshot.revision })} />} />
    </div>}
    {catalogOpen && snapshot && <AddRuntimeWizard key={wizardPreset?.instance.instanceId ?? 'catalog'}
      catalog={catalogRows} entries={entries} checking={checking} preset={wizardPreset}
      revision={snapshot.revision} zh={zh} trigger={addTrigger} onClose={() => { setCatalogOpen(false); setWizardPreset(undefined); }}
      onSaved={id => { setSelectedId(id); void refreshPool(); }} />}
    {editor && <RuntimeEditorDialog key={editor.revision} editor={editor} saving={busy} zh={zh}
      error={feedback?.code ? feedback.text : ''}
      onClose={() => { setEditor(undefined); setFeedback(undefined); }}
      onReload={feedback?.code === 'RUNTIME_INSTANCE_REVISION_CONFLICT' ? draft => void reloadEditor(draft) : undefined}
      onSave={value => void action(() => save(value, editor.revision))} />}
    {deletion && <Overlay ariaLabel={zh ? '删除实例' : 'Delete instance'} panelClassName="runtime-dialog" onClose={() => setDeletion(undefined)}>
      {({ requestClose }) => <>
        <h2>{zh ? '删除实例' : 'Delete instance'}</h2>
        <p>{runtimeDisplayName(deletion.row, zh)} · {deletion.row.instance.instanceId}</p>
        <p>{zh ? '删除实例后，绑定它的机器人需要重新选择引擎。删除全局默认实例时将回到 Peer Core。'
          : 'Bots bound to this instance will need a new engine. Deleting the global default restores Peer Core.'}</p>
        <div className="runtime-actions">
          <button type="button" className="ui-button is-ghost" onClick={requestClose}>{zh ? '取消' : 'Cancel'}</button>
          <button type="button" className="ui-button is-primary" disabled={busy} onClick={() => {
            const { row, revision } = deletion;
            setDeletion(undefined);
            void action(async () => {
              const result = await mutation(await clientApi.runtimeInstancesDelete({ instanceId: row.instance.instanceId, expectedRevision: revision }));
              if (!result) return;
              setSelectedId(result.defaultInstanceId);
              setFeedback({ text: result.defaultChanged
                ? (zh ? '实例已删除，Peer Core 成为全局默认。' : 'Instance deleted. Peer Core is now the global default.')
                : (zh ? '实例已删除。' : 'Instance deleted.') });
              await refreshAfterRuntimeWrite();
              await Promise.all([probeAvailableRuntimes(), refreshPool()]);
            });
          }}>{zh ? '确认删除' : 'Confirm deletion'}</button>
        </div>
      </>}
    </Overlay>}
  </article>;
}
