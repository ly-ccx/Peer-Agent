import { useCallback, useEffect, useId, useRef, useState } from 'react';
import type { BrowserControlAction, BrowserSelectionView, BrowserTabChoice } from '@peer-agent/protocol';
import './browser-controls.css';
import { clientApi } from '../../clientApi';
import { useWorkspaceRead } from './workspaceRead';

type Props = { workspaceId: string; conversationId: string; zh: boolean };

export function BrowserControls(props: Props) {
  const [open, setOpen] = useState(false);
  return <section className="ws-browser-controls">
    <button type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
      {props.zh ? '浏览器会话与配置' : 'Browser sessions and profiles'}
    </button>
    {open && <BrowserSelection key={JSON.stringify([props.workspaceId, props.conversationId])} {...props} />}
  </section>;
}

function BrowserSelection({ workspaceId, conversationId, zh }: Props) {
  const titleId = useId();
  const [name, setName] = useState('');
  const [endpoint, setEndpoint] = useState('');
  const [tab, setTab] = useState('');
  const discovery = useRef<string | undefined>(undefined);
  const [instance, setInstance] = useState<{ id: string; tabs: readonly BrowserTabChoice[] }>();
  const [ttl, setTtl] = useState(300);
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
  const read = useWorkspaceRead(JSON.stringify([workspaceId, conversationId]), useCallback(async () => {
    const [profiles, status] = await Promise.all([request({ action: 'profiles' }), request({ action: 'status' })]);
    return { observedAt: Date.now(), profiles: profiles.profiles ?? [], selections: status.selections ?? [], session: status.session };
  }, [request, workspaceId, conversationId]));
  const { refresh } = read;
  useEffect(() => {
    const seconds = read.data?.selections.map(row => row.expiresInSeconds);
    if (!seconds?.length) return;
    const timer = window.setTimeout(refresh, (Math.min(...seconds) + 1) * 1000);
    return () => window.clearTimeout(timer);
  }, [read.data, refresh]);
  async function run(action: BrowserControlAction) {
    setBusy(true);
    setError('');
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
      read.refresh();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }
  function selection(row: BrowserSelectionView) {
    const expires = new Date((read.data?.observedAt ?? Date.now()) + row.expiresInSeconds * 1000);
    return <div className="ws-browser-selection" key={row.selectionId}>
      <span>{row.details.profile?.name ?? row.details.origin} · {row.details.targetKind}
        <small>{zh ? '本次选择 ID' : 'Selection ID'} <code>{row.selectionId}</code></small>
        <small>{row.details.profileCategory === 'external' ? (zh ? '外部 Chrome 配置' : 'External Chrome profile') : (zh ? '命名持久配置' : 'Named persistent profile')} · {zh ? '目标' : 'Target'} {row.details.targetId ?? row.details.profile?.profileId}</small>
        <small>{zh ? '到期时间' : 'Expires at'} <time dateTime={expires.toISOString()}>{expires.toLocaleTimeString(zh ? 'zh-CN' : 'en-US')}</time></small>
      </span>
      {row.details.targetKind === 'explicit_attach' && <button className="ws-browser-danger" onClick={() => void run({ action: 'revoke', selectionId: row.selectionId })}>{zh ? '撤销并断开' : 'Revoke and disconnect'}</button>}
    </div>;
  }
  return <fieldset className="ws-browser-fields" aria-labelledby={titleId} disabled={busy}>
    <h4 id={titleId}>{zh ? '当前会话' : 'Current session'}</h4>
    <div className="ws-browser-form"><p role="status">{read.data ? read.data.session?.targetKind ?? (zh ? '未连接' : 'Disconnected') : (zh ? '读取中…' : 'Loading…')}</p>
    <button onClick={read.refresh}>{zh ? '刷新' : 'Refresh'}</button></div>
    {read.data?.selections.length ? <p>{zh ? '在当前 Bot 对话中提供本次选择 ID，然后核对审批范围。' : 'Give the selection ID to this Bot in the current conversation, then review its approval request.'}</p> : null}
    {read.data?.selections.map(selection)}
    <h4>{zh ? '命名配置' : 'Named profiles'}</h4>
    {read.data?.profiles.map(p => <div className="ws-line" key={p.profileId}>
      <span>{p.name}</span>
      <button onClick={() => void run({ action: 'select_profile', profileId: p.profileId })}>{zh ? '选择' : 'Select'}</button>
      {deleting === p.profileId ? <>
        <button className="ws-browser-danger" onClick={() => void run({ action: 'delete_profile', profileId: p.profileId })}>{zh ? '删除登录态并撤销授权' : 'Delete sign-in data and revoke grants'}</button>
        <button onClick={() => setDeleting('')}>{zh ? '取消' : 'Cancel'}</button>
      </> : <button className="ws-browser-danger" onClick={() => setDeleting(p.profileId)}>{zh ? '删除' : 'Delete'}</button>}
    </div>)}
    <div className="ws-browser-form"><label>{zh ? '新配置名称' : 'New profile name'} <input value={name} maxLength={100} onChange={e => setName(e.target.value)} /></label>
    <button disabled={!name.trim()} onClick={() => void run({ action: 'create_profile', name })}>{zh ? '创建' : 'Create'}</button></div>
    <h4>{zh ? '连接 Chrome 标签页' : 'Connect a Chrome tab'}</h4>
    <p>{zh ? '在 Chrome 144+ 打开 chrome://inspect/#remote-debugging 并启用远程调试。输入该实例的 DevToolsActivePort 文件路径，然后在 Chrome 中确认连接。' : 'Enable remote debugging in Chrome 144+ at chrome://inspect/#remote-debugging. Enter the path to that instance’s DevToolsActivePort file, then review the connection in Chrome.'}</p>
    <div className="ws-browser-form"><label>DevToolsActivePort <input value={endpoint} onChange={e => { setEndpoint(e.target.value); discardDiscovery(); setInstance(undefined); }} /></label>
    <button disabled={!endpoint.trim()} onClick={() => void run({ action: 'discover', endpointFile: endpoint, discoveryId: crypto.randomUUID() })}>{zh ? '列出该实例标签页' : 'List tabs in this instance'}</button></div>
    {instance && <>
      <select aria-label={zh ? '目标标签页' : 'Target tab'} value={tab} onChange={e => setTab(e.target.value)}>
        <option value="">{zh ? '选择标签页' : 'Choose a tab'}</option>
        {instance.tabs.map(t => <option key={t.targetId} value={t.targetId}>{t.origin} · {t.targetId}</option>)}
      </select>
      <label>{zh ? '有效期（秒）' : 'Lifetime (seconds)'} <input type="number" min="1" max="900" value={ttl} onChange={e => setTtl(e.target.valueAsNumber)} /></label>
      <button disabled={!tab || !Number.isInteger(ttl) || ttl < 1 || ttl > 900} onClick={() => void run({ action: 'attach', instanceId: instance.id, targetId: tab, ttlSeconds: ttl })}>{zh ? '选择本次目标' : 'Select for this session'}</button>
    </>}
    {(error || read.error) && <p role="alert">{error || read.error}</p>}
  </fieldset>;
}
