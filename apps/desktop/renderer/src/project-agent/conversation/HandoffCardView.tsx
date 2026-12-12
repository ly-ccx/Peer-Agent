import { useRef, useState } from 'react';
import type { I18nRuntime } from '@peer-agent/i18n';
import { handoffReason, type HandoffAction, type HandoffCard } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import type { BotChatCard } from '../state/botConversationState';

function reasonText(data: HandoffCard, i18n: I18nRuntime) {
  const reason = handoffReason(data.stoppedReason);
  if (reason === 'conflict') return i18n.t(data.conflictFiles?.length ? 'projectAgent.handoff.files' : 'projectAgent.handoff.unknownFiles');
  if (reason === 'ready') return null;
  if (reason !== 'dirty' || !data.dirtySummary) return i18n.t(`projectAgent.handoff.${reason}`);
  const { modifiedCount: modified, untrackedCount: untracked, unfinishedGitOp: operation } = data.dirtySummary;
  if (operation) return i18n.t(modified || untracked ? 'projectAgent.handoff.both' : 'projectAgent.handoff.operation', { modified, untracked, operation });
  return i18n.t('projectAgent.handoff.counts', { modified, untracked });
}

export function HandoffCardView({ card, workspaceId, i18n, disabled, onOpenWork, refresh }: {
  card: BotChatCard;
  workspaceId: string;
  i18n: I18nRuntime;
  disabled: boolean;
  onOpenWork?: (sessionId: string) => void;
  refresh: () => Promise<void>;
}) {
  const [confirming, setConfirming] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  const operation = useRef<{ action: HandoffAction; id: string; busy: boolean } | null>(null);
  const { sessionId, questionId } = card.refs ?? {};
  const data = card.handoff;
  if (!data || !sessionId || !questionId) return <p role="status">{i18n.t('projectAgent.handoff.unavailable')}</p>;
  const ready = data.actions.includes('merge_now');
  const conflict = data.stoppedReason === 'merge_conflict';
  const status = ready ? 'ready' : conflict ? 'conflict' : 'paused';
  const title = data.matterNumber ? `#${data.matterNumber} ${data.title}` : data.title;
  const files = conflict && Array.isArray(data.conflictFiles) ? data.conflictFiles.slice(0, 5) : [];
  const remaining = (data.conflictFilesTotal ?? data.conflictFiles?.length ?? 0) - files.length;
  const busy = disabled || pending;
  const act = async (action: HandoffAction) => {
    if (busy || operation.current?.busy || !data.actions.includes(action)) return;
    if (action === 'discard_changes' && !confirming) { setConfirming(true); return; }
    // Only transport uncertainty retries the same operation identity.
    const id = operation.current?.action === action ? operation.current.id : crypto.randomUUID();
    operation.current = { action, id, busy: true };
    setPending(true);
    setError('');
    try {
      const result = await clientApi.projectAgentActHandoffCard({
        workspaceId, sessionId, questionId, cardId: card.cardId, action, operationId: id,
        ...(data.targetBranch ? { expectedTargetBranch: data.targetBranch } : {}),
        ...(data.targetTip ? { expectedTargetTip: data.targetTip } : {}),
        ...(action === 'discard_changes' ? { confirmDiscard: true } : {}),
      });
      operation.current = null;
      if (!result.ok && result.status !== 'stopped') setError(i18n.t('projectAgent.handoff.unavailable'));
      await refresh();
    } catch {
      if (operation.current) operation.current.busy = false;
      setError(i18n.t('projectAgent.chat.actionFailed'));
    } finally {
      setConfirming(false);
      setPending(false);
    }
  };
  return <section className="bot-handoff" data-status={status} data-card-id={card.cardId} aria-busy={pending} aria-label={title}>
    <header><span aria-hidden="true" /><strong title={title}>{title}</strong>
      <time dateTime={data.updatedAt} title={data.updatedAt}>{i18n.t(`projectAgent.handoff.${status}`)}</time>
    </header>
    <div className="bot-handoff-target">
      <span>{i18n.t('projectAgent.handoff.target')}</span>
      <code>{data.targetBranch || i18n.t('projectAgent.handoff.unknownTarget')}</code>
      {data.baseDiverged && data.baseRef ? <span>· {i18n.t('projectAgent.handoff.base')} <code>{data.baseRef}</code></span> : null}
    </div>
    {!ready && <div className="bot-handoff-reason">{reasonText(data, i18n)}
      {data.stoppedReason && <code>{data.stoppedReason}</code>}
    </div>}
    {files.length > 0 && <div className="bot-handoff-files">
      {files.map(path => <code key={path}>{path}</code>)}
      {remaining > 0 && <span>{i18n.t('projectAgent.handoff.more', { count: remaining })}</span>}
    </div>}
    <div className="bot-handoff-actions">
      {confirming ? <>
        <span>{i18n.t('projectAgent.handoff.confirm')}</span>
        <button type="button" disabled={busy} onClick={() => setConfirming(false)}>{i18n.t('projectAgent.chat.cancelDiscardPending')}</button>
        <button type="button" disabled={busy} data-action="confirm" onClick={() => void act('discard_changes')}>{i18n.t('projectAgent.handoff.discard')}</button>
      </> : <>
        {data.actions.map(action => <button key={action} type="button" data-action={action} disabled={busy} onClick={() => void act(action)}>
          {i18n.t(!ready && action === 'defer' ? 'projectAgent.handoff.later' : `projectAgent.handoff.${action}`)}
        </button>)}
        {status === 'paused' && onOpenWork && <button type="button" onClick={() => onOpenWork(sessionId)}>{i18n.t('projectAgent.handoff.view')}</button>}
      </>}
    </div>
    {error && <span role="alert">{error}</span>}
  </section>;
}
