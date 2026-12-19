import { matterWaitReason } from './collaboration';
import { useRef, useState, type FormEvent } from 'react';
import type { Matter, MatterClosingBlocker, MatterExternalLinkInput, MatterResult, MatterRun } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { useResourceRead } from '../../ui/resources/useResourceState';
import { useRuntimeDirectory } from '../../settings/useRuntimeDirectory';
import { runtimeDisplayName } from '../../settings/runtimeDirectoryState';
import { PeerIcon } from '../../ui/icons';
import { MatterHandoffDialog } from './MatterHandoffDialog';
import { createMatterOperationIds } from './matterState';
import { matterForceCloseReason } from './collaboration';

const linkKinds = [
  ['pr', 'PR'], ['issue', 'Issue'], ['url', 'URL'], ['ci', 'CI'],
  ['wait', 'Wait'], ['deliverable', 'Deliverable'],
] as const;

function externalUrl(value: string) {
  try {
    const url = new URL(value);
    return ['https:', 'http:'].includes(url.protocol) && !url.username && !url.password ? url.href : null;
  } catch {
    return null;
  }
}

function blockerText(blocker: MatterClosingBlocker, zh: boolean) {
  switch (blocker.kind) {
    case 'external_wait': return blocker.reason;
    case 'active_run': return zh ? '执行尝试仍未停稳' : 'An attempt is still unsettled';
    case 'pending_settlement': return zh ? '执行尚未结算' : 'Execution is awaiting settlement';
    case 'pending_approval': return zh ? '仍有动作待审批' : 'An action still needs approval';
    case 'missing_acceptance': return zh ? '交付尚未签收' : 'Delivery is awaiting acceptance';
    case 'pending_decision': return zh ? '仍有决定待回复' : 'A decision still needs an answer';
    case 'unmet_criterion': return blocker.text;
  }
}

type ClosePreview = Extract<MatterResult<'close_preview'>, { ok: true }>;

export function MatterLedgerControls({ parentWait, workspaceId, matter, runs, zh, onRefresh, moreRuns }: {
  workspaceId: string;
  matter: Matter;
  runs: readonly MatterRun[];
  zh: boolean;
  onRefresh: () => void;
  parentWait?: string;
  moreRuns?: boolean;
}) {
  const { matterId } = matter;
  const scope = { workspaceId, matterId };
  const run = runs[0];
  const frozen = run?.runtimeIdentity;
  const directory = useRuntimeDirectory();
  const engine = directory.entries.find(row => row.instance.instanceId === frozen?.runtimeInstanceId);
  const engineName = engine ? runtimeDisplayName(engine, zh)
    : frozen?.runRuntimeKind === 'peer' ? 'Peer Core'
      : frozen?.runtimeInstanceId ?? (zh ? '尚未启动' : 'No attempt yet');
  const branch = run?.git?.taskBranch ?? run?.deliveryBinding?.taskBranch;

  const active = !['delivered', 'cancelled'].includes(matter.status) && !matter.cancelSettling;
  const wait = parentWait ?? matter.waitingOn?.reason ?? matter.waiting?.reason;
  const [editing, setEditing] = useState<MatterExternalLinkInput | null>(null);
  const [closing, setClosing] = useState(false);
  const [extraBlockers, setExtraBlockers] = useState<{ revision: number; items: readonly MatterClosingBlocker[] }>();
  const [reason, setReason] = useState('');
  const [handoff, setHandoff] = useState(false);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const lock = useRef(false);
  const handoffButton = useRef<HTMLButtonElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const operations = useRef(createMatterOperationIds());
  const preview = useResourceRead<ClosePreview>(JSON.stringify([workspaceId, matterId, matter.revision, closing]), async () => {
    const result = await clientApi.projectMatter({ ...scope, method: 'close_preview' });
    if (!result.ok) throw Error(result.code);
    return result;
  }, closing && active);
  const blockers = extraBlockers?.revision === preview.value?.revision && extraBlockers
    ? extraBlockers.items : preview.value?.closingBlockers;
  function returnToMatter() {
    setClosing(false);
    setExtraBlockers(undefined);
    setError('');
    closeButton.current?.focus({ preventScroll: true });
  }
  async function submitClose() {
    const reviewed = preview.value;
    if (lock.current || !reviewed || reviewed.revision !== matter.revision || !blockers) return;
    const version = { ...scope, revision: reviewed.revision, briefRevision: reviewed.briefRevision };
    const payload = blockers.length
      ? { ...version, method: 'force_close' as const, forceReason: matterForceCloseReason(reason, zh) }
      : { ...version, method: 'close' as const };
    lock.current = true;
    setBusy(true);
    setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: operations.current.for(payload) });
      if (!result.ok) {
        if (result.closingBlockers?.length) setExtraBlockers({ revision: reviewed.revision, items: result.closingBlockers });
        else setError(result.code);
        onRefresh();
        return;
      }
      operations.current.clear();
      setReason('');
      returnToMatter();
      onRefresh();
    } catch {
      setError(zh ? '结案回执未送达，可重试' : 'Close receipt unavailable. Retry to check the outcome.');
    } finally {
      setBusy(false);
      lock.current = false;
    }
  }
  async function saveLink(event: FormEvent) {
    event.preventDefault();
    if (!editing || lock.current) return;
    const url = externalUrl(editing.url.trim());
    if (!url) {
      setError(zh ? '请输入有效的 HTTP 或 HTTPS 地址' : 'Enter a valid HTTP or HTTPS URL');
      return;
    }
    const payload = { ...scope, revision: matter.revision, briefRevision: matter.briefRevision,
      method: 'link_external' as const, link: { ...editing, label: editing.label.trim(), url } };
    lock.current = true;
    setBusy(true);
    setError('');
    try {
      const result = await clientApi.projectMatter({ ...payload, operationId: operations.current.for(payload) });
      if (!result.ok) { setError(result.code); onRefresh(); return; }
      operations.current.clear();
      setEditing(null);
      onRefresh();
    } catch {
      setError(zh ? '暂时无法保存外链' : 'Could not save the link');
    } finally {
      setBusy(false);
      lock.current = false;
    }
  }

  return <section className="matter-thin-ledger" aria-label={zh ? '执行与结案' : 'Execution and closure'}>
    {wait && <p className="matter-thin-wait">{zh ? '阻塞项' : 'Blocker'} · {matterWaitReason(wait, zh)}</p>}
    <dl className="matter-thin-kv">
      <div><dt>{zh ? '执行引擎' : 'Engine'}</dt><dd>{engineName}</dd></div>
      {branch && <div><dt>{zh ? '任务分支' : 'Task branch'}</dt><dd><code title={branch}>{branch}</code></dd></div>}
      <div><dt>{zh ? '外链追踪' : 'External links'}</dt><dd className="matter-thin-links">
        {matter.externalLinks?.map(link => {
          const url = externalUrl(link.url);
          if (!url) return null;
          return <button key={`${link.kind}:${link.url}`} className="matter-thin-chip" type="button" title={`${link.state} · ${url}`}
            onClick={() => void clientApi.openBrowserExternal(url).then(result => {
              if (!result?.ok) setError(zh ? '无法打开外链' : 'Unable to open link');
            }).catch(() => setError(zh ? '无法打开外链' : 'Unable to open link'))}>
            {link.label}<PeerIcon name="arrowUpRight" size={12} />
          </button>;
        })}
        {active && <button type="button" className="matter-thin-button" aria-expanded={!!editing} onClick={() => {
          setError('');
          setEditing(current => current ? null : { kind: 'url', url: '', label: '', state: 'tracked' });
        }}>{zh ? '管理外链' : 'Manage links'}</button>}
      </dd></div>
      <div><dt>{zh ? '尝试记录' : 'Attempts'}</dt><dd>
        {run ? moreRuns ? `${runs.length}+` : (zh ? `第 ${runs.length} 次尝试` : `Attempt ${runs.length}`) : '—'}
      </dd></div>
    </dl>
    {editing && active && <form className="matter-thin-guard" onSubmit={event => void saveLink(event)}>
      {!!matter.externalLinks?.length && <label>{zh ? '编辑现有外链' : 'Edit existing link'}
        <select value={matter.externalLinks.findIndex(link => link.kind === editing.kind && link.url === editing.url)}
          onChange={event => {
            const link = matter.externalLinks?.[Number(event.target.value)];
            setEditing(link ? { kind: link.kind, label: link.label, url: link.url, state: link.state }
              : { kind: 'url', label: '', url: '', state: 'tracked' });
          }}>
          <option value={-1}>{zh ? '添加外链' : 'Add a link'}</option>
          {matter.externalLinks.map((link, index) => <option key={`${link.kind}:${link.url}`} value={index}>{link.label}</option>)}
        </select>
      </label>}
      <label>{zh ? '类型' : 'Type'}<select value={editing.kind}
        onChange={event => setEditing({ ...editing, kind: event.target.value as MatterExternalLinkInput['kind'] })}>
        {linkKinds.map(([kind, label]) => <option key={kind} value={kind}>{label}</option>)}
      </select></label>
      <label>{zh ? '名称' : 'Label'}<input required value={editing.label} maxLength={240}
        onChange={event => setEditing({ ...editing, label: event.target.value })} /></label>
      <label>{zh ? '地址' : 'URL'}<input type="url" required value={editing.url} maxLength={2048}
        onChange={event => setEditing({ ...editing, url: event.target.value })} /></label>
      <label>{zh ? '状态' : 'State'}<input required value={editing.state} maxLength={160}
        onChange={event => setEditing({ ...editing, state: event.target.value })} /></label>
      <button className="matter-thin-button is-keycap" type="submit" disabled={busy}>{zh ? '保存外链' : 'Save link'}</button>
    </form>}
    {active && <div className="matter-ledger-actions">
      <button ref={handoffButton} className="matter-ledger-action" type="button" disabled={!frozen || closing}
        onClick={() => setHandoff(true)}>{zh ? '交接引擎…' : 'Hand off engine…'}</button>
      <button ref={closeButton} className="matter-ledger-action" type="button" aria-expanded={closing} disabled={busy}
        onClick={() => closing ? returnToMatter() : setClosing(true)}>{runs.some(run => run.hostStatus === 'result_ready')
          ? (zh ? '验收结案…' : 'Accept and close…')
          : (zh ? '结案…' : 'Close…')}</button>
    </div>}
    {closing && active && <section className="matter-thin-guard" aria-label={zh ? '结案门禁' : 'Closing requirements'}>
      {blockers?.length ? <>
        <strong className="matter-thin-status"><span className="bot-work-status-dot" data-status="attention" aria-hidden="true" />
          {zh ? `结案门禁：仍有 ${blockers.length} 项未闭合` : `${blockers.length} outstanding closing requirements`}</strong>
        <ul>{blockers.map((blocker, index) => <li key={`${blocker.kind}:${index}`}>{blockerText(blocker, zh)}</li>)}</ul>
        <p>{zh ? '强制结案会将原因和当前阻塞快照一并归档。' : 'Force closing archives the reason and the current blockers.'}</p>
        <textarea aria-label={zh ? '强制结案原因（选填）' : 'Reason for force closing (optional)'} value={reason} maxLength={4096}
          placeholder={zh ? '原因选填，留空记为「用户手动结案」' : 'Optional. Blank is recorded as “Closed by user”.'}
          onChange={event => setReason(event.target.value)} />
      </> : <p role="status">{preview.error
        ? (zh ? '暂时无法核对结案条件' : 'Unable to check closing requirements')
        : preview.value ? (zh ? '确认结案并移入历史归档。' : 'Confirm closure and move to history.')
          : (zh ? '正在核对结案条件…' : 'Checking closing requirements…')}</p>}
      <div className="matter-thin-actions is-end">
        <button className="matter-thin-button" type="button" disabled={busy} onClick={returnToMatter}>{zh ? '返回' : 'Back'}</button>
        {preview.error && <button className="matter-thin-button" type="button" onClick={() => void preview.reload()}>{zh ? '重试' : 'Retry'}</button>}
        <button className="matter-thin-button is-keycap" type="button" disabled={busy || !preview.value}
          onClick={() => void submitClose()}>{blockers?.length ? (zh ? '强制结案' : 'Force close') : (zh ? '确认结案' : 'Confirm closure')}</button>
      </div>
    </section>}
    {error && <p className="matter-thin-error" role="alert">{error}</p>}
    {handoff && frozen && <MatterHandoffDialog {...scope} from={frozen.runtimeInstanceId} zh={zh}
      restoreFocusRef={handoffButton} onClose={() => setHandoff(false)} onCommitted={onRefresh} />}
  </section>;
}
