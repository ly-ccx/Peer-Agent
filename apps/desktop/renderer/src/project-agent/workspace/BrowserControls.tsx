import { useCallback, useEffect, useId, useRef, useState } from 'react';
import type { BrowserControlAction, BrowserSelectionView, BrowserTabChoice } from '@peer-agent/protocol';
import { CopyButton } from '../../ui/CopyButton';
import { EmptyState } from '../../ui/EmptyState';
import { CraftedObjectIcon, PeerIcon } from '../../ui/icons';
import { inputRecoveryFor } from '../state/useInputRecovery';
import './browser-controls.css';
import { clientApi } from '../../clientApi';
import { useResourceRead } from '../../ui/resources/useResourceState';

type Props = { workspaceId: string; conversationId: string; zh: boolean; onOpenChat?: () => void };

export function BrowserControls(props: Props) {
  const [open, setOpen] = useState(false);
  return <section className="ws-browser-controls">
    <button type="button" className="ws-browser-toggle" aria-expanded={open} onClick={() => setOpen((current) => !current)}>
      <span>{props.zh ? '浏览器会话与配置' : 'Browser sessions and profiles'}</span>
      <PeerIcon name="chevronRight" size={14} className="ws-browser-toggle-chevron" />
    </button>
    {open && <BrowserSelection key={JSON.stringify([props.workspaceId, props.conversationId])} {...props} />}
  </section>;
}

function BrowserSelection({ workspaceId, conversationId, zh, onOpenChat }: Props) {
  const titleId = useId();
  const [name, setName] = useState('');
  const [endpoint, setEndpoint] = useState('');
  const [tab, setTab] = useState('');
  const discovery = useRef<string | undefined>(undefined);
  const [instance, setInstance] = useState<{ id: string; tabs: readonly BrowserTabChoice[] }>();
  const [ttl, setTtl] = useState(300);
  const [custom, setCustom] = useState(false);
  const [notice, setNotice] = useState('');
  const [deleting, setDeleting] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const request = useCallback(async (action: BrowserControlAction) => {
    const result = await clientApi.projectAgentWorkspaceRequest('browser.control', { workspaceId, conversationId, ...action });
    if (!result.ok) throw new Error(result.code);
    return result;
  }, [workspaceId, conversationId]);
  const discardDiscovery = useCallback(() => {
    const id = discovery.current;
    discovery.current = undefined;
    if (id) void request({ action: 'detach', selectionId: id }).catch(() => {});
  }, [request]);
  useEffect(() => discardDiscovery, [discardDiscovery]);
  const read = useResourceRead(JSON.stringify([workspaceId, conversationId]), useCallback(async () => {
    const [profiles, status] = await Promise.all([request({ action: 'profiles' }), request({ action: 'status' })]);
    return { observedAt: Date.now(), profiles: profiles.profiles ?? [], selections: status.selections ?? [], session: status.session };
  }, [request, workspaceId, conversationId]));
  const { reload: refresh } = read;
  useEffect(() => {
    const seconds = read.value?.selections.map(row => row.expiresInSeconds);
    if (!seconds?.length) return;
    const timer = window.setTimeout(refresh, (Math.min(...seconds) + 1) * 1000);
    return () => window.clearTimeout(timer);
  }, [read.value, refresh]);
  async function run(action: BrowserControlAction) {
    setBusy(true);
    setError(''); setNotice('');
    if (action.action === 'discover') {
      discardDiscovery();
      discovery.current = action.discoveryId;
      setInstance(undefined);
    }
    try {
      const result = await request(action);
      if (action.action === 'discover' && result.instanceId) {
        if (discovery.current !== result.instanceId) {
          await request({ action: 'detach', selectionId: result.instanceId });
          return;
        }
        setInstance({ id: result.instanceId, tabs: result.tabs ?? [] });
        setTab('');
      }
      if (action.action === 'attach') {
        discovery.current = undefined;
        setInstance(undefined);
      }
      if (action.action === 'delete_profile') setDeleting('');
      if (action.action === 'create_profile') setName('');
      read.reload();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }
  async function connect(mode: 'auto' | 'pick') {
    setBusy(true); setError(''); setNotice('');
    try {
      const file = await clientApi.resolveChromeEndpoint(mode);
      if (!file) {
        if (mode === 'auto') setError(zh ? '未检测到连接文件。请启用 Chrome 远程调试，或选择文件。' : 'Connection file not found. Enable remote debugging in Chrome or choose a file.');
        return;
      }
      setEndpoint(file);
      await run({ action: 'discover', endpointFile: file, discoveryId: crypto.randomUUID() });
    } catch { setError(zh ? '无法取得连接文件，请重试。' : 'Could not access the connection file. Try again.'); }
    finally { setBusy(false); }
  }
  async function cite(row: BrowserSelectionView) {
    setBusy(true); setError(''); setNotice('');
    try {
      const status = await request({ action: 'status' });
      if (!status.selections?.some(selection => selection.selectionId === row.selectionId && selection.details.origin === row.details.origin)) {
        setError(zh ? '共享已结束，请重新选择标签页。' : 'Sharing has ended. Select the tab again.');
        void read.reload();
        return;
      }
      const draft = inputRecoveryFor(workspaceId);
      if (!draft.getSnapshot().ready && !await draft.load()) throw Error('DRAFT_UNAVAILABLE');
      const text = draft.getSnapshot().draft.text;
      const reference = zh ? `浏览器标签页：${row.details.origin}（${row.selectionId}）` : `Browser tab: ${row.details.origin} (${row.selectionId})`;
      if (!text.includes(reference)) draft.edit({ text: [text, reference].filter(Boolean).join('\n') });
      if (!await draft.flush()) throw Error('DRAFT_SAVE_FAILED');
      setNotice(zh ? '已加入对话草稿，待你发送。' : 'Added to your conversation draft, ready to send.');
      onOpenChat?.();
    } catch { setError(zh ? '草稿暂时无法保存，请重试。' : 'Could not save the draft. Try again.'); }
    finally { setBusy(false); }
  }
  const selected = read.value?.selections ?? [];
  const external = selected.filter(row => row.details.targetKind === 'explicit_attach');
  const tabs = instance?.tabs ?? [];
  return <fieldset className="ws-browser-fields" aria-labelledby={titleId} disabled={busy}>
    <div className="ws-browser-title"><CraftedObjectIcon kind="browser" /><h4 id={titleId}>{zh ? '连接我的 Chrome 浏览器' : 'Connect my Chrome browser'}</h4>
      <small role="status" data-connected={!read.error && Boolean(external.length || instance)}>{read.error ? (zh ? '状态待确认' : 'Status unconfirmed') : external.length || instance ? (zh ? '已连接' : 'Connected') : read.value ? (zh ? '未连接' : 'Disconnected') : (zh ? '读取中…' : 'Loading…')}</small></div>
    <section><h4>{zh ? '1. 连接浏览器' : '1. Connect browser'}</h4>
      <p>{zh ? '在 Chrome 144+ 的 chrome://inspect/#remote-debugging 启用远程调试，并在 Chrome 中确认连接。' : 'Enable remote debugging at chrome://inspect/#remote-debugging in Chrome 144+, then confirm the connection in Chrome.'}</p>
      <div className="ws-browser-form"><button onClick={() => void connect('auto')}>{zh ? '自动检测' : 'Auto-detect'}</button>
        <button onClick={() => void connect('pick')}>{zh ? '选择文件' : 'Choose file'}</button></div>
    </section>
    <section><h4>{zh ? '2. 选择要共享的标签页' : '2. Choose a tab to share'}</h4>
      {tabs.map((t, index) => <button key={t.targetId} className="ws-browser-tab" aria-pressed={tab === t.targetId} onClick={() => setTab(t.targetId)}>
        <PeerIcon name="globe" size={16} /><span><strong>{new URL(t.origin).hostname}</strong><small>{t.origin}</small></span>
        <small>{zh ? `标签 ${index + 1}` : `Tab ${index + 1}`}</small></button>)}
      {external.map(row => <div className="ws-browser-selection" key={row.selectionId}>
        <PeerIcon name="globe" size={16} /><span><strong>{row.details.origin ? new URL(row.details.origin).hostname : (zh ? '已共享标签' : 'Shared tab')}</strong><small>{row.details.origin}</small><small>{zh ? '到期时间' : 'Expires at'} {new Date((read.value?.observedAt ?? Date.now()) + row.expiresInSeconds * 1000).toLocaleTimeString(zh ? 'zh-CN' : 'en-US')}</small></span>
        <button className="ws-browser-danger" onClick={() => void run({ action: 'revoke', selectionId: row.selectionId })}>{zh ? '撤销并断开' : 'Revoke and disconnect'}</button>
      </div>)}
      {!tabs.length && !external.length && <EmptyState kind="empty" zh={zh} message={instance ? (zh ? '此浏览器暂时没有可共享的标签页。' : 'No shareable tabs in this browser.') : (zh ? '连接后可在这里选择标签页。' : 'Connect to see available tabs.')} />}
    </section>
    <section><h4>{zh ? '3. 选择共享时长' : '3. Choose sharing duration'}</h4>
      <div className="ws-browser-form">{[5, 10, 15].map(minutes => <button key={minutes} aria-pressed={!custom && ttl === minutes * 60}
        onClick={() => { setCustom(false); setTtl(minutes * 60); }}>{minutes}{zh ? ' 分钟' : ' min'}</button>)}
        <button aria-pressed={custom} onClick={() => setCustom(true)}>{zh ? '自定义' : 'Custom'}</button>
        {custom && <label>{zh ? '秒（1–900）' : 'Seconds (1–900)'} <input type="number" min="1" max="900" value={Number.isFinite(ttl) ? ttl : ''} onChange={e => setTtl(e.target.valueAsNumber)} /></label>}
      </div>
    </section>
    <details data-browser-connection-diagnostics><summary><PeerIcon name="chevronRight" size={13} />{zh ? '高级路径与连接标识' : 'Advanced paths and connection IDs'}</summary>
      <label>DevToolsActivePort <input value={endpoint} onChange={e => { setEndpoint(e.target.value); discardDiscovery(); setInstance(undefined); }} /></label>
      <button disabled={!endpoint.trim()} onClick={() => void run({ action: 'discover', endpointFile: endpoint, discoveryId: crypto.randomUUID() })}>{zh ? '列出该实例标签页' : 'List tabs in this instance'}</button>
      {selected.map(row => <div key={row.selectionId}><code>selectionId {row.selectionId} · targetKind {row.details.targetKind} · {row.details.profile?.profileId || row.details.targetId}</code>
        <CopyButton text={row.selectionId} zh={zh} label={zh ? '复制选择 ID' : 'Copy selection ID'} /></div>)}
    </details>
    <details><summary><PeerIcon name="chevronRight" size={13} />{zh ? '命名配置' : 'Named profiles'}</summary>
    {read.value?.profiles.map(p => <div className="ws-line" key={p.profileId}>
      <span>{p.name}</span>
      <button onClick={() => void run({ action: 'select_profile', profileId: p.profileId })}>{zh ? '选择' : 'Select'}</button>
      {deleting === p.profileId ? <>
        <button className="ws-browser-danger" onClick={() => void run({ action: 'delete_profile', profileId: p.profileId })}>{zh ? '删除登录态并撤销授权' : 'Delete sign-in data and revoke grants'}</button>
        <button onClick={() => setDeleting('')}>{zh ? '取消' : 'Cancel'}</button>
      </> : <button className="ws-browser-danger" onClick={() => setDeleting(p.profileId)}>{zh ? '删除' : 'Delete'}</button>}
    </div>)}
    <div className="ws-browser-form"><label>{zh ? '新配置名称' : 'New profile name'} <input value={name} maxLength={100} onChange={e => setName(e.target.value)} /></label>
    <button disabled={!name.trim()} onClick={() => void run({ action: 'create_profile', name })}>{zh ? '创建' : 'Create'}</button></div>
      {selected.filter(row => row.details.profile).map(row => <small key={row.selectionId}>{row.details.profile?.name} · {zh ? '已选择' : 'Selected'}</small>)}
    </details>
    <div className="ws-browser-form ws-browser-actions"><button onClick={read.reload}>{zh ? '刷新' : 'Refresh'}</button>
      {instance && <button disabled={!tab || !Number.isInteger(ttl) || ttl < 1 || ttl > 900} onClick={() => void run({ action: 'attach', instanceId: instance.id, targetId: tab, ttlSeconds: ttl })}>{zh ? '共享所选标签' : 'Share selected tab'}</button>}
      {external.map(row => <button key={row.selectionId} className="ws-browser-primary" disabled={read.error} onClick={() => void cite(row)}>{zh ? '在当前对话引用此标签' : 'Reference tab in current chat'}{external.length > 1 && ` · ${row.details.origin}`}</button>)}
    </div>
    {notice && <p role="status">{notice}</p>}
    {(error || read.error) && <p role="alert">{error || (zh ? '暂时无法读取连接状态，请刷新重试。' : 'Connection status unavailable. Refresh to try again.')}</p>}
  </fieldset>;
}
