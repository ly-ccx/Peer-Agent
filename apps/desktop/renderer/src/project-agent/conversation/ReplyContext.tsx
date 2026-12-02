import type { I18nRuntime } from '@peer-agent/i18n';
import { useEffect, useState, type ReactNode } from 'react';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons';
import type { BotChatMessage } from '../state/botConversationState';
import { readMemoryRecords, type MemoryRecord } from '../state/drawerState';
import { EvidenceList } from './EvidenceList';
import '../styles/bot-reply-context.css';
import type { BotAvatar as BotAvatarModel, ProjectAgentActivity } from '@peer-agent/protocol';
import { BotAvatar } from '../BotAvatar';
import { replyActivityLabel } from '../state/replyActivityLabel';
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
export function ReplyContext({ i18n, onOpenDetails, onQuote, activity, statusLabel, busy = false, replying = false, onRefresh, avatar, workspaceId, botLabel }: {
  readonly i18n: I18nRuntime; readonly onOpenDetails?: () => void; readonly activity?: ProjectAgentActivity;
  readonly avatar?: BotAvatarModel; readonly workspaceId?: string; readonly botLabel?: string;
  readonly statusLabel?: string | null; readonly busy?: boolean; readonly onRefresh?: () => void;
  readonly replying?: boolean;
  readonly onQuote?: () => void;
}) {
  const ref = useReplyFooterBounds();
  const label = statusLabel === undefined ? replyActivityLabel(activity, i18n) : statusLabel;
  const thinking = busy || statusLabel === undefined && Boolean(label) && activity?.phase !== 'awaiting_permission';
  const live = Boolean(label) || replying;
  return <div ref={ref} className="bot-reply-context" data-running={live} data-quotable={Boolean(onQuote) && !live}>
    <button type="button" disabled={!onOpenDetails} aria-label={label ? `${label} · ${i18n.t('projectAgent.chat.context.details')}` : i18n.t('projectAgent.chat.context.details')} title={i18n.t('projectAgent.chat.context.details')} onClick={event => {
      event.currentTarget.focus({ preventScroll: true });
      onOpenDetails?.();
    }}>{replying ? <PeerIcon name="ellipsis" size={20} className={`bot-reply-typing-dots${busy ? ' is-active' : ''}`} /> : thinking && avatar && workspaceId && botLabel
      ? <BotAvatar avatar={avatar} label={botLabel} workspaceId={workspaceId} mood="thinking" animate />
      : label ? <PeerIcon name={busy ? 'loader' : 'info'} size={14} className={busy ? 'bot-reply-loading-icon' : undefined} /> : null}{label
      ? <span className={thinking && !replying ? 'bot-context-running bot-thinking-status-label' : 'bot-context-running'} role="status">{label}</span>
      : replying ? null : <span>{i18n.t('projectAgent.chat.context.details')}</span>}</button>
    {onRefresh && !live ? <button type="button" onClick={onRefresh}>{i18n.t('projectAgent.chat.reply.refresh')}</button> : null}
    {onQuote && !live ? <button type="button" onClick={event => {
      onQuote();
      window.getSelection()?.removeAllRanges();
      event.currentTarget.closest('.bot-convo')?.querySelector<HTMLTextAreaElement>('.bot-composer textarea')?.focus({ preventScroll: true });
    }}><span>{i18n.t('projectAgent.chat.quote')}</span></button> : null}
  </div>;
}

/** Read-only metadata, rendered exclusively inside the reply detail drawer. */
export function ReplyDetailsContext({ workspaceId, message, evidenceRefs = [], i18n, onOpenEvidence, children }: {
  readonly workspaceId: string; readonly message?: BotChatMessage; readonly i18n: I18nRuntime;
  readonly onOpenEvidence?: (id: string) => void; readonly children?: ReactNode;
  readonly evidenceRefs?: readonly string[];
}) {
  const refs = [...new Set([...(message?.meta.evidenceRefs ?? []), ...evidenceRefs])];
  const surfacing = message?.meta.surfacing;
  const verdicts = message?.marks.filter(mark => mark.outcome && mark.outcome in VERDICTS) ?? [];
  const hasMemoryRefs = Boolean(message?.meta.memoryUsed?.length || message?.meta.memoryLearned?.length);
  const policy = useResourceRead(workspaceId, async () => {
    const result = await clientApi.projectMemoryPolicy({ workspaceId });
    if (!result.ok || !result.policy) throw Error(result.code);
    return result.policy;
  }, hasMemoryRefs);
  useEffect(() => {
    if (!hasMemoryRefs) return;
    return clientApi.onProjectAgentChanged(event => {
      if (event.memoryPolicyChanged && event.workspaceIds?.includes(workspaceId)) void policy.reload();
    });
  }, [hasMemoryRefs, workspaceId, policy.reload]);
  const showMemory = hasMemoryRefs && !policy.loading && !policy.error
    && policy.value?.useMemory === true && !policy.value.rootStatus.readOnly;
  return <div className="bot-reply-context-body">
      {children}
      {refs.length ? <EvidenceList refs={refs} i18n={i18n} onOpen={onOpenEvidence} /> : null}
      {showMemory ? <>
        <MemoryContext workspaceId={workspaceId} ids={message?.meta.memoryUsed ?? []} i18n={i18n} learned={false} />
        <MemoryContext workspaceId={workspaceId} ids={message?.meta.memoryLearned ?? []} i18n={i18n} learned />
      </> : null}
      {verdicts.length || surfacing && surfacing in SURFACING ? <div className="bot-context-metadata">
        {verdicts.map((mark, index) => <span key={index}>{i18n.t(VERDICTS[mark.outcome as keyof typeof VERDICTS])}</span>)}
        {surfacing && surfacing in SURFACING ? <span className="bot-reply-delivery"><PeerIcon name="info" size={13} />{i18n.t('projectAgent.chat.surfacingLabel')}{i18n.t(SURFACING[surfacing as keyof typeof SURFACING])}</span> : null}
      </div> : null}
  </div>;
}

function MemoryContext({ workspaceId, ids, i18n, learned }: { readonly workspaceId: string; readonly ids: readonly string[]; readonly i18n: I18nRuntime; readonly learned: boolean }) {
  const [open, setOpen] = useState(false);
  const [rows, setRows] = useState<readonly MemoryRecord[]>([]);
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  if (!ids.length) return null;
  return <div className="bot-memory-chip"><button type="button" aria-expanded={open} disabled={pending} onClick={() => {
    if (open) { setOpen(false); return; }
    setPending(true); setFailed(false);
    void clientApi.projectMemoryList({ workspaceId, ids }).then(result => {
      const records = readMemoryRecords(result?.items);
      setRows(records.filter(item => ids.includes(item.id))); setOpen(true);
    }).catch(() => { setFailed(true); setOpen(true); }).finally(() => setPending(false));
  }}><PeerIcon name="fileText" size={13} />{i18n.t(learned ? 'projectAgent.chat.memoryLearned' : 'projectAgent.chat.memoryUsed', { count: ids.length })}<PeerIcon name={open ? 'chevronUp' : 'chevronDown'} size={12} /></button>
    {open ? rows.length ? <ul>{rows.map(row => <li key={row.id}>{row.text}</li>)}</ul> : <p role={failed ? 'alert' : 'status'}>{i18n.t('projectAgent.chat.context.memoryUnavailable')}</p> : null}
  </div>;
}
