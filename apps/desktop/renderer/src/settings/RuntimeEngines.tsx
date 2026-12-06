import { useCallback, useEffect, useRef, useState } from 'react';
import type { RuntimeInstanceSettings, RuntimeInstanceWriteReceipt, RuntimePoolStatus } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Overlay } from '../app/components/Overlay';
import { clientApi } from '../clientApi';
import { ExecutorIcon, executorKindFromRuntime } from '../project-agent/ExecutorIcon';
import { PeerIcon } from '../ui/icons';
import { engineDetails, quotaSourceLabel, runtimeReason } from './runtimeCatalog';
import { RuntimeEngineDetail, RuntimeStatus } from './RuntimeEngineDetail';
import { RuntimeCatalogDialog, RuntimeEditorDialog, type RuntimeEditor } from './RuntimeEngineDialogs';
import { bindingForRuntime, newRuntimeInstance, presetRuntimeId, runtimeDisplayName, runtimeProtocol, runtimeSelectable, type RuntimeDirectoryEntry } from './runtimeDirectoryState';
import { probeAvailableRuntimes, probeRuntimeDirectory, refreshAfterRuntimeWrite, useRuntimeDirectory } from './useRuntimeDirectory';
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

export function RuntimeEngines({ i18n, modelCount, onOpenProviders }: {
  i18n: I18nRuntime; modelCount: number; onOpenProviders: () => void;
}) {
  const zh = i18n.locale.startsWith('zh');
  const { snapshot, manifests, entries, checking, error } = useRuntimeDirectory();
  const { pool, poolError, refreshPool } = useRuntimePool();
  const [selectedId, setSelectedId] = useState('');
  const [catalogOpen, setCatalogOpen] = useState(false);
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
    setCatalogOpen(false);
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
        <p>{zh ? '管理运行回合的本机引擎。Peer 内置引擎使用你已连接的模型服务。' : 'Manage local engines that run turns. Peer Built-in uses your connected model providers.'}</p></div>
      <div className="runtime-actions">
        <button type="button" className="ui-button" disabled={!snapshot || !!checking.size || busy}
          onClick={() => void Promise.all([probeRuntimeDirectory(rows.filter(row => row.source !== 'catalog').map(row => row.instance.instanceId), true), refreshPool()])}>
          {zh ? '检测全部' : 'Probe all'}
        </button>
        <button type="button" className="ui-button" disabled={!idle || busy} onClick={() => void action(async () => {
          const receipt = await clientApi.runtimePoolRelease({ all: true });
          setFeedback({ text: zh ? `已释放 ${receipt.releasedCount} 个空闲进程，跳过 ${receipt.skippedBusyCount} 个运行中的实例。`
            : `Released ${receipt.releasedCount} idle processes. Skipped ${receipt.skippedBusyCount} busy instances.` });
          await refreshPool();
        })}>{zh ? '释放空闲进程' : 'Release idle processes'}</button>
        <button type="button" className="ui-button is-primary" ref={addTrigger} aria-haspopup="dialog" disabled={!snapshot}
          onClick={() => setCatalogOpen(true)}><PeerIcon name="plus" size={14} />{zh ? '添加引擎' : 'Add engine'}</button>
      </div>
    </header>
    <div className="runtime-pool-strip" role="status">
      {poolError ? runtimeReason('runtime_pool_unavailable', zh) : !pool ? (zh ? '正在读取运行池…' : 'Reading process pool…')
        : zh ? `运行池 · ${slots.length} 个受管进程 · ${idle} 个空闲 · ${activeTurns} 个运行中回合`
          : `Process pool · ${slots.length} managed · ${idle} idle · ${activeTurns} running turns`}
      {poolError && <button type="button" className="ui-button is-ghost" onClick={() => void refreshPool()}>{zh ? '重试' : 'Retry'}</button>}
    </div>
    {snapshot && <p className="runtime-default-hint">{zh ? '仅用于后续新建的对话与缺省派单，不影响已开始的对话。'
      : 'Applies to future chats and default dispatches. Existing chats keep their engine.'}</p>}
    {!snapshot && <p role="status">{!error && i18n.t('forms.loading')}</p>}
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
            <span className="llm-runtime-tile"><ExecutorIcon size={16} kind={executorKindFromRuntime(binding.kind, row.manifest.icon)} /></span>
            <span className="llm-runtime-copy">
              <span><strong>{runtimeDisplayName(row, zh)}</strong>{id === defaultId && <small className="runtime-default">{zh ? '新对话默认引擎' : 'Default engine for new chats'}</small>}</span>
              <small>{runtimeProtocol[row.manifest.transport]} · <RuntimeStatus entry={row} zh={zh} checking={checking.has(id)} /></small>
              {summary && <small>{summary}</small>}
            </span>
          </button>;
        })}
      </section>
      <RuntimeEngineDetail key={selected.instance.instanceId} entry={selected} zh={zh} isDefault={selected.instance.instanceId === defaultId}
        checking={checking.has(selected.instance.instanceId)} modelCount={modelCount}
        globalDefault={<button type="button" className="ui-button is-ghost" disabled={busy || !runtimeSelectable(selected) || checking.has(selected.instance.instanceId)}
          title={engineDetails(selected, zh)}
          onClick={() => void action(() => selected.source === 'discovered'
            ? save(instanceSettings(selected.instance), snapshot.revision, true)
            : setGlobalDefault(selected.instance.instanceId, snapshot.revision))}>{zh ? '设为新对话默认引擎' : 'Set as default engine for new chats'}</button>}
        actions={<>
          <button type="button" className="ui-button is-ghost" disabled={checking.has(selected.instance.instanceId)}
            onClick={() => void Promise.all([probeRuntimeDirectory([selected.instance.instanceId]), refreshPool()])}>{zh ? '重新检测' : 'Probe again'}</button>
          {selected.manifest.category !== 'builtin' && <>
            {selected.source === 'configured'
              ? <button type="button" className="ui-button is-ghost" onClick={() => openEditor('edit', selected)}>{zh ? '编辑' : 'Edit'}</button>
              : <button type="button" className="ui-button is-ghost" onClick={() => openEditor('connect', selected)}>{zh ? '接入' : 'Connect'}</button>}
            <button type="button" className="ui-button is-ghost" onClick={() => openEditor('clone', selected)}>{zh ? '克隆账号' : 'Clone account'}</button>
            {selected.source === 'configured' && <button type="button" className="ui-button is-ghost"
              onClick={() => setDeletion({ row: selected, revision: snapshot.revision })}>{zh ? '删除实例' : 'Delete instance'}</button>}
          </>}
        </>} />
    </div>}
    <footer className="runtime-center-footer">
      <p>{i18n.t('settings.runtimes.providersHint')}</p>
      <button className="ui-button is-ghost" type="button" onClick={onOpenProviders}>
        {i18n.t('settings.runtimes.openProviders')} <PeerIcon name="arrowRight" size={14} />
      </button>
    </footer>
    {catalogOpen && snapshot && <RuntimeCatalogDialog entries={catalogRows} zh={zh} busy={busy} trigger={addTrigger}
      error={feedback?.code ? feedback.text : undefined}
      onReload={feedback?.code === 'RUNTIME_INSTANCE_REVISION_CONFLICT'
        ? () => void action(async () => { await refreshAfterRuntimeWrite(); }) : undefined}
      onClose={() => setCatalogOpen(false)} select={entry => {
        if (entry.source === 'configured') {
          setSelectedId(entry.instance.instanceId);
          setCatalogOpen(false);
        } else if (entry.source === 'discovered') {
          void action(() => save(instanceSettings(entry.instance), snapshot.revision));
        } else openEditor('connect', entry);
      }} />}
    {editor && <RuntimeEditorDialog key={editor.revision} editor={editor} saving={busy} zh={zh}
      error={feedback?.code ? feedback.text : ''}
      onClose={() => { setEditor(undefined); setFeedback(undefined); }}
      onReload={feedback?.code === 'RUNTIME_INSTANCE_REVISION_CONFLICT' ? draft => void reloadEditor(draft) : undefined}
      onSave={value => void action(() => save(value, editor.revision))} />}
    {deletion && <Overlay ariaLabel={zh ? '删除实例' : 'Delete instance'} panelClassName="runtime-dialog" onClose={() => setDeletion(undefined)}>
      {({ requestClose }) => <>
        <h2>{zh ? '删除实例' : 'Delete instance'}</h2>
        <p>{runtimeDisplayName(deletion.row, zh)} · {deletion.row.instance.instanceId}</p>
        <p>{zh ? '删除实例后，绑定它的机器人需要重新选择引擎。删除全局默认实例时将回到 Peer 内置引擎。'
          : 'Bots bound to this instance will need a new engine. Deleting the global default restores Peer Built-in.'}</p>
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
                ? (zh ? '实例已删除，Peer 内置引擎成为全局默认。' : 'Instance deleted. Peer Built-in is now the global default.')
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
