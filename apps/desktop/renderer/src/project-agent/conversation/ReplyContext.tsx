import type { MemoryRef } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import { Children, useEffect, useState, type ReactNode } from 'react';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import type { BotChatMessage } from '../state/botConversationState';
import { readMemoryRecords } from '../state/drawerState';
import '../styles/bot-reply-context.css';
import { TracePulse } from './BotProcess';
import { useReplyFooterBounds } from './useReplyFooterBounds';
import { useResourceRead } from '../../ui/resources/useResourceState';

const VERDICTS = {
  passed: 'projectAgent.chat.verdict.passed', failed: 'projectAgent.chat.verdict.failed',
  partial: 'projectAgent.chat.verdict.partial', unverifiable: 'projectAgent.chat.verdict.unverifiable',
} as const;
const SURFACING = {
  interrupt: 'projectAgent.chat.surfacing.interrupt', message: 'projectAgent.chat.surfacing.message',
  digest: 'projectAgent.chat.surfacing.digest', silent: 'projectAgent.chat.surfacing.silent',
} as const;

/** Reply metadata stays discoverable without competing with the answer or pending work. */
export function ReplyContext({ i18n, onOpenDetails, statusLabel: label, busy = false, replying = false, elapsed, onRefresh }: {
  readonly i18n: I18nRuntime; readonly onOpenDetails?: () => void;
  readonly statusLabel?: string | null; readonly busy?: boolean; readonly onRefresh?: () => void;
  readonly replying?: boolean; readonly elapsed?: string;
}) {
  const ref = useReplyFooterBounds();
  const live = Boolean(label) || replying;
  return <div ref={ref} className="bot-reply-context" data-running={live}>
    <button type="button" disabled={!onOpenDetails} aria-label={label ? `${label} · ${i18n.t('projectAgent.chat.context.details')}` : i18n.t('projectAgent.chat.context.details')} title={i18n.t('projectAgent.chat.context.details')} onClick={event => {
      event.currentTarget.focus({ preventScroll: true });
      onOpenDetails?.();
    }}>{replying ? <TracePulse active={busy} /> : label ? <PeerIcon name="info" size={14} /> : null}
      {label ? <span className="bot-context-running" role="status">{label}</span> : null}
      {elapsed ? <span className="bot-reply-live-time" aria-hidden="true"> · {elapsed}</span> : null}
      {!live ? <span>{i18n.t('projectAgent.chat.context.details')}</span> : null}
    </button>
    {onRefresh && !live ? <button type="button" onClick={onRefresh}>{i18n.t('projectAgent.chat.reply.refresh')}</button> : null}
  </div>;
}

/** Read-only metadata, rendered exclusively inside the reply detail drawer. */
export function ReplyDetailsContext({ workspaceId, message, i18n, children }: {
  readonly workspaceId: string; readonly message?: BotChatMessage; readonly i18n: I18nRuntime;
  readonly children?: ReactNode;
}) {
  const surfacing = message?.meta.surfacing;
  const verdicts = message?.marks.filter(mark => mark.outcome && mark.outcome in VERDICTS) ?? [];
  const meta = message?.meta;
  const hasMemoryRefs = Boolean(meta?.memoryUsed?.length || meta?.memoryLearned?.length || meta?.autoInjected?.length || meta?.explicitRead?.length || meta?.userCorrected?.length);
  const policy = useResourceRead(workspaceId, async () => {
    const result = await clientApi.projectMemoryPolicy({ workspaceId });
    if (!result.ok || !result.policy) throw Error(result.code);
    return result.policy;
  }, hasMemoryRefs);
  // A policy refresh must replace the memory rows without unmounting the disclosure.
  // Treating `loading` as hidden drops the open state, so the list never returns.
  const [memoryRefresh, setMemoryRefresh] = useState(0);
  useEffect(() => {
    if (!hasMemoryRefs) return;
    return clientApi.onProjectAgentChanged(event => {
      if (event.memoryPolicyChanged && event.workspaceIds?.includes(workspaceId)) {
        void policy.reload();
        setMemoryRefresh(value => value + 1);
      }
    });
  }, [hasMemoryRefs, workspaceId, policy.reload]);
  const admitsMemory = policy.value?.useMemory === true
    && (!policy.value.rootStatus.readOnly || policy.value.rootStatus.status === 'legacy_memory_writer_fenced');
  const showMemory = hasMemoryRefs && policy.loaded && !policy.error && admitsMemory;
  const showMeta = verdicts.length > 0 || Boolean(surfacing && surfacing in SURFACING);
  const nodes = Children.toArray(children).filter(Boolean);
  if (!nodes.length && !showMemory && !showMeta) return null;
  return <div className="bot-reply-context-body">
      {nodes}
      {showMemory ? <section className="bot-trace-card bot-trace-memory-card">
        <MemoryContext admitted={showMemory} workspaceId={workspaceId} ids={meta?.explicitRead?.length ? meta.explicitRead.map(ref => ref.id) : meta?.memoryUsed ?? []} references={meta?.explicitRead} refresh={memoryRefresh} i18n={i18n} label="projectAgent.chat.memoryUsed" />
        <MemoryContext admitted={showMemory} workspaceId={workspaceId} ids={meta?.autoInjected?.map(ref => ref.id) ?? []} references={meta?.autoInjected} refresh={memoryRefresh} i18n={i18n} label="projectAgent.chat.memoryAutoInjected" />
        <MemoryContext admitted={showMemory} workspaceId={workspaceId} ids={meta?.userCorrected?.map(ref => ref.id) ?? []} references={meta?.userCorrected} refresh={memoryRefresh} i18n={i18n} label="projectAgent.chat.memoryUserCorrected" />
        <MemoryContext admitted={showMemory} workspaceId={workspaceId} ids={meta?.memoryLearned ?? []} references={meta?.learned} refresh={memoryRefresh} i18n={i18n} label="projectAgent.chat.memoryLearned" />
      </section> : null}
      {showMeta ? <div className="bot-trace-card bot-context-metadata">
        {verdicts.map((mark, index) => <span key={index}>{i18n.t(VERDICTS[mark.outcome as keyof typeof VERDICTS])}</span>)}
        {surfacing && surfacing in SURFACING ? <span className="bot-reply-delivery"><PeerIcon name="info" size={13} />{i18n.t('projectAgent.chat.surfacingLabel')}{i18n.t(SURFACING[surfacing as keyof typeof SURFACING])}</span> : null}
      </div> : null}
  </div>;
}

function MemoryContext({ workspaceId, ids, i18n, references, label, admitted, refresh }: {
  readonly workspaceId: string; readonly ids: readonly string[]; readonly references?: readonly MemoryRef[]; readonly i18n: I18nRuntime;
  readonly label: 'projectAgent.chat.memoryUsed' | 'projectAgent.chat.memoryLearned' | 'projectAgent.chat.memoryAutoInjected' | 'projectAgent.chat.memoryUserCorrected'; readonly admitted: boolean;
  readonly refresh: number;
}) {
  const [open, setOpen] = useState(false);
  if (!admitted || !ids.length) return null;
  return <div className="bot-memory-chip"><button type="button" aria-expanded={open} onClick={() => setOpen(value => !value)}>
    <PeerIcon name="fileText" size={13} />{i18n.t(label, { count: ids.length })}
    <PeerIcon name={open ? 'chevronUp' : 'chevronDown'} size={12} /></button>
    {open && <MemoryRows workspaceId={workspaceId} ids={ids} references={references} refresh={refresh} i18n={i18n} />}
  </div>;
}

function MemoryRows({ workspaceId, ids, references, refresh, i18n }: {
  readonly workspaceId: string; readonly ids: readonly string[]; readonly references?: readonly MemoryRef[]; readonly refresh: number; readonly i18n: I18nRuntime;
}) {
  const rows = useResourceRead(JSON.stringify([workspaceId, ids, references, refresh]), async () => {
    const result = await clientApi.projectMemoryList({ workspaceId, ids, ...(references?.length ? { references } : {}) });
    return readMemoryRecords(result?.items).filter(item => ids.includes(item.id));
  });
  if (rows.loading) return <p role="status">{i18n.t('projectAgent.background.loading')}</p>;
  if (!rows.value?.length) return <p role={rows.error ? 'alert' : 'status'}>{i18n.t('projectAgent.chat.context.memoryUnavailable')}</p>;
  return <ul>{rows.value.map(row => <li key={row.id}>{row.text}</li>)}</ul>;
}

export function LearnedMemoryChip({ workspaceId, turnId, reference, i18n }: import('@peer-agent/protocol').MemoryLearnedRequest & { i18n: I18nRuntime }) {
  const params = {workspaceId, turnId, reference};
  const receipt = useResourceRead(JSON.stringify(params), async () => clientApi.projectMemoryLearnedReceipt(params));
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  useEffect(() => clientApi.onProjectAgentChanged(event => {
    if (event.workspaceIds?.includes(workspaceId)) void receipt.reload();
  }), [workspaceId, receipt.reload]);
  if (receipt.loading || receipt.error || !receipt.value?.ok) return null;
  async function submit(global: boolean) {
    setPending(true);
    setError('');
    try {
      const result = global ? await clientApi.projectMemoryProposeRescope({...params,target:'global'}) : await clientApi.projectMemoryProposeUndo(params);
      if (!result.ok) throw Error(result.code);
      await receipt.reload();
    } catch (e) { setError(String(e)); } finally { setPending(false); }
  }
  return <span className="bot-memory-chip">{i18n.t('projectAgent.drawer.memory.review.learned')} <button type="button" disabled={pending} onClick={() => void submit(false)}>{i18n.t('projectAgent.drawer.memory.review.undo')}</button>
    {receipt.value.canPromote && <button type="button" disabled={pending} onClick={() => void submit(true)}>{i18n.t('projectAgent.drawer.memory.review.global')}</button>}
    {error && <span role="alert">{error}</span>}</span>;
}
