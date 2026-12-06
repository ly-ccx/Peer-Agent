import { useEffect, useRef, useState, type RefObject } from 'react';
import { Dropdown } from '../../app/components/Dropdown';
import { Overlay } from '../../app/components/Overlay';
import { clientApi } from '../../clientApi';
import { runtimeDisplayName, runtimeSelectable } from '../../settings/runtimeDirectoryState';
import { probeAvailableRuntimes, useRuntimeDirectory } from '../../settings/useRuntimeDirectory';
import { PeerIcon } from '../../ui/icons';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { createMatterOperationIds } from './matterState';
import '../styles/conversation-runtime.css';

function handoffMessage(code: string, zh: boolean) {
  switch (code) {
    case 'HANDOFF_BLOCKED_ACTIVE_RUN': return zh ? '先完成或停止现有尝试，并处理待批事项。' : 'Settle the current attempt and any pending decisions first.';
    case 'HANDOFF_BLOCKED_UNKNOWN_OUTCOME': return zh ? '先核对结果未知的执行。' : 'Resolve the unknown execution outcome first.';
    case 'HANDOFF_BLOCKED_WORKTREE_UNSETTLED': return zh ? '先核对共享工作树上的变更。' : 'Settle the changes in the shared worktree first.';
    case 'HANDOFF_PREVIEW_STALE': return zh ? '来源或目标已变更，请重新预览。' : 'The source or target changed. Refresh the preview.';
    default: return code;
  }
}

export function MatterHandoffDialog({ workspaceId, matterId, from, zh, restoreFocusRef, onClose, onCommitted }: {
  workspaceId: string; matterId: string; from: string; zh: boolean;
  restoreFocusRef: RefObject<HTMLElement | null>; onClose: () => void; onCommitted: () => void;
}) {
  const { entries } = useRuntimeDirectory();
  useEffect(() => { void probeAvailableRuntimes(); }, []);
  const eligible = entries.filter(row => row.source === 'configured' && row.instance.instanceId !== from && runtimeSelectable(row));
  const [selection, select] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const lock = useRef(false);
  const settled = useRef(false);
  const operations = useRef(createMatterOperationIds());
  const instanceId = eligible.find(row => row.instance.instanceId === selection)?.instance.instanceId ?? eligible[0]?.instance.instanceId;
  const scope = { workspaceId, matterId };
  const preview = useResourceRead(JSON.stringify([workspaceId, matterId, instanceId]), () =>
    clientApi.projectMatter({ ...scope, method: 'handoff_runtime_preview', targetRuntime: { instanceId: instanceId! } }), !!instanceId);
  const value = preview.value?.ok ? preview.value : null;
  const code = preview.value?.ok === false ? preview.value.code : preview.error ? 'MATTER_UNAVAILABLE' : undefined;
  const title = zh ? '交接给其他引擎' : 'Hand off to another engine';
  const pack = value?.pack;
  const rows = pack ? [
    [zh ? '当前目标' : 'Current goal', [pack.currentGoal]],
    [zh ? '决定' : 'Decisions', pack.decisions],
    [zh ? '涉及文件' : 'Touched files', pack.touchedFiles],
    [zh ? '最近进展' : 'Recent progress', [pack.recentTurnsSummary]],
    [zh ? '待处理' : 'Open questions', pack.openQuestions],
  ] as const : [];
  async function submit(requestClose: () => void) {
    if (!value || !instanceId || lock.current) return;
    const payload = { ...scope, method: 'handoff_runtime' as const, targetRuntime: { instanceId }, previewToken: value.previewToken };
    lock.current = true;
    setBusy(true);
    setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: operations.current.for(payload) });
      if (!result.ok) { setError(handoffMessage(result.code, zh)); return; }
      settled.current = true;
      onCommitted();
      requestClose();
    } catch {
      setError(zh ? '交接回执未送达，可重试核对。' : 'Handoff receipt unavailable. Retry to check the outcome.');
    } finally {
      lock.current = false;
      setBusy(false);
    }
  }

  return <Overlay ariaLabel={title} panelClassName="bot-handoff-modal" backdropClassName="bot-handoff-backdrop"
    restoreFocusRef={restoreFocusRef} onRequestClose={() => !lock.current || settled.current} onClose={onClose}>
    {({ requestClose }) => <>
      <header className="bot-handoff-header">
        <div><h2>{title}</h2><p>{zh ? '在同一任务书下创建新的执行尝试。' : 'Create a new attempt in this matter.'}</p></div>
        <button type="button" className="bot-handoff-close" aria-label={zh ? '关闭' : 'Close'} disabled={busy} onClick={requestClose}>
          <PeerIcon name="close" size={14} />
        </button>
      </header>
      <div className={`bot-handoff-guard${code ? ' is-blocked' : ''}`} role="status">
        <span><i aria-hidden="true" data-state={value ? 'settled' : 'pending'} />{code ? handoffMessage(code, zh)
          : value ? (zh ? '源尝试已停稳' : 'Source attempt settled')
            : instanceId ? (zh ? '正在核对执行状态…' : 'Checking source attempt…') : (zh ? '没有可用引擎' : 'No available engines')}</span>
        <button type="button" className="bot-handoff-refresh" disabled={busy || !instanceId}
          onClick={() => { setError(''); void preview.reload(); }}>{zh ? '重新检查' : 'Check again'}</button>
      </div>
      <div className="bot-handoff-target">
        <span>{zh ? '目标执行引擎' : 'Target engine'}</span>
        <Dropdown className="bot-handoff-target-picker" ariaLabel={zh ? '目标执行引擎' : 'Target engine'}
          disabled={busy || !eligible.length} value={instanceId ?? ''}
          options={eligible.map(row => ({ value: row.instance.instanceId, label: runtimeDisplayName(row, zh) }))}
          onChange={id => { select(id); setError(''); }} />
      </div>
      {value && <section className="bot-handoff-pack">
        <div className="bot-handoff-pack-head"><strong>{zh ? '交接简报' : 'Context brief'}</strong><span>{value.handoffPackBytes} / 8192 B</span></div>
        <dl className="bot-handoff-pack-list">{rows.filter(([, texts]) => texts.length).map(([label, texts]) =>
          <div className="bot-handoff-pack-item" key={label}><dt>{label}</dt><dd><ul>{texts.map((text, index) =>
            <li key={index}>{text}</li>)}</ul></dd></div>)}</dl>
      </section>}
      {error && <p className="bot-handoff-error" role="alert">{error}</p>}
      <footer className="bot-handoff-footer">
        <button type="button" className="bot-handoff-cancel" disabled={busy} onClick={requestClose}>{zh ? '取消' : 'Cancel'}</button>
        <button type="button" className="bot-handoff-confirm" disabled={busy || preview.loading || !value}
          onClick={() => void submit(requestClose)}>{busy ? (zh ? '正在交接…' : 'Handing off…') : (zh ? '确认交接' : 'Confirm handoff')}</button>
      </footer>
    </>}
  </Overlay>;
}
