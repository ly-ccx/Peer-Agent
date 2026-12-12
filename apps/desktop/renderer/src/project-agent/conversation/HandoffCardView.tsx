import { OverflowMenu, type OverflowMenuItem } from '../../app/components/OverflowMenu';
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
  const [copied, setCopied] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  const operation = useRef<{ key: string; id: string; busy: boolean } | null>(null);
  const { sessionId, questionId } = card.refs ?? {};
  const data = card.handoff;
  if (!data || !sessionId || !questionId) return <p role="status">{i18n.t('projectAgent.handoff.unavailable')}</p>;
  const ready = data.actions.includes('merge_now');
  const conflict = data.stoppedReason === 'merge_conflict';
  const landed = data.status === 'already_landed';
  const published = data.status === 'published_branch';
  const closed = data.status === 'closed_external';
  const mismatch = data.branchMismatch && !conflict && !landed && !published;
  const status = landed ? 'already_landed' : published ? 'published_branch' : closed ? 'closed_external'
    : data.status === 'delivered' ? 'delivered' : data.status === 'repairing' ? 'repairing'
    : data.status === 'discarded' ? 'discarded' : data.status === 'failed' ? 'failure'
    : ready ? 'ready' : conflict ? 'conflict' : 'paused';
  const hit = data.alreadyLandedOn?.ref;
  const statusLabel = landed && hit && hit !== data.baseRef && hit !== data.expectedBaseBranch ? 'landedElsewhere' : status;
  const title = data.matterNumber ? `#${data.matterNumber} ${data.title}` : data.title;
  const files = conflict && Array.isArray(data.conflictFiles) ? data.conflictFiles.slice(0, 5) : [];
  const remaining = (data.conflictFilesTotal ?? data.conflictFiles?.length ?? 0) - files.length;
  const busy = disabled || pending;
  const act = async (action: HandoffAction, cleanupWorktree = false) => {
    if (busy || operation.current?.busy || !data.actions.includes(action)) return;
    if (action === 'discard_changes' && !confirming) { setConfirming(true); return; }
    // Only transport uncertainty retries the same operation identity.
    const key = JSON.stringify([card.cardId, action, cleanupWorktree, data.targetBranch, data.targetTip, data.baseBranchTip]);
    const id = operation.current?.key === key ? operation.current.id : crypto.randomUUID();
    operation.current = { key, id, busy: true };
    setPending(true);
    setError('');
    try {
      const result = await clientApi.projectAgentActHandoffCard({
        workspaceId, sessionId, questionId, cardId: card.cardId, action, operationId: id,
        ...(data.targetBranch ? { expectedTargetBranch: data.targetBranch } : {}),
        ...(data.targetTip ? { expectedTargetTip: data.targetTip } : {}),
        ...(action === 'mark_already_landed' ? { cleanupWorktree } : {}),
        ...(action === 'discard_changes' ? { confirmDiscard: true } : {}),
      });
      operation.current = null;
      if (!result.ok && result.status !== 'stopped') setError(i18n.t(`projectAgent.handoff.${handoffReason(result.reason)}`));
      await refresh();
    } catch {
      if (operation.current) operation.current.busy = false;
      setError(i18n.t('projectAgent.chat.actionFailed'));
    } finally {
      setConfirming(false);
      setPending(false);
    }
  };
  const view = onOpenWork && <button type="button" onClick={() => onOpenWork(sessionId)}>{i18n.t('projectAgent.handoff.view')}</button>;
  const button = (action: HandoffAction, label = i18n.t(`projectAgent.handoff.${action}`), clean = false) =>
    data.actions.includes(action) && <button type="button" data-action={action} disabled={busy}
      onClick={() => void act(action, clean)}>{label}</button>;
  const close = (clean: boolean) => button('mark_already_landed',
    i18n.t(clean ? published ? 'projectAgent.handoff.publishedClean' : 'projectAgent.handoff.clean' : 'projectAgent.handoff.mark_already_landed'), clean);
  const publish = button('publish_branch_for_pr');
  const menu: OverflowMenuItem[] = [];
  const add = (action: HandoffAction, label: string, clean = false) => {
    if (data.actions.includes(action)) menu.push({ key: action + String(clean), label, disabled: busy,
      danger: action === 'discard_changes', onSelect: () => void act(action, clean) });
  };
  if (conflict) add('publish_branch_for_pr', i18n.t('projectAgent.handoff.publish_branch_for_pr'));
  add('mark_already_landed', i18n.t('projectAgent.handoff.externalClean'), true);
  add('mark_already_landed', i18n.t('projectAgent.handoff.externalClose'));
  if (mismatch) add('defer', i18n.t('projectAgent.handoff.later'));
  if (!conflict && !ready && onOpenWork) menu.push({ key: 'view', label: i18n.t('projectAgent.handoff.view'), onSelect: () => onOpenWork(sessionId) });
  if (mismatch) add('discard_changes', i18n.t('projectAgent.handoff.discard_changes'));
  const openOrCopy = async () => {
    try {
      if (data.compareUrl && /^https:\/\/(github|gitlab)\.com\//.test(data.compareUrl)) {
        if (!(await clientApi.openBrowserExternal(data.compareUrl)).ok) setError(i18n.t('projectAgent.chat.actionFailed'));
      } else if (data.publishedBranch) {
        await navigator.clipboard.writeText(data.publishedBranch);
        setCopied(true);
      }
    } catch { setError(i18n.t('projectAgent.chat.actionFailed')); }
  };
  const dirty = data.dirtySummary;
  const branch = data.targetBranch || i18n.t('projectAgent.handoff.unknownTarget');
  const actions = landed ? <>{close(true)}{close(false)}{view}</>
    : published ? <><button type="button" onClick={() => void openOrCopy()}>
      {i18n.t(data.compareUrl ? 'projectAgent.handoff.open' : copied ? 'projectAgent.handoff.copied' : 'projectAgent.handoff.copy')}
    </button>{close(true)}{error && close(false)}</>
    : conflict ? <>{button('resolve_conflict_in_task')}{button('handle_manually')}{button('discard_changes')}</>
    : mismatch ? <>{data.canMergeToBaseBranch && button('merge_to_base_branch', i18n.t('projectAgent.handoff.merge_to_base_branch', { branch: data.expectedBaseBranch ?? '' }))}
      {publish}{button('recheck_target')}</>
    : ready ? <>{button('merge_now')}{button('defer')}</>
    : <>{button('recheck_target')}{publish}{button('defer', i18n.t('projectAgent.handoff.later'))}</>;
  if (closed) return <section className="bot-handoff" data-status={status} data-card-id={card.cardId} aria-busy={false} aria-label={title}>
    <header><span aria-hidden="true" /><time>{i18n.t('projectAgent.handoff.closed_external')}</time>
      {data.landedRef && <code>{data.landedRef}</code>}
      {i18n.t(data.worktreeCleaned ? 'projectAgent.handoff.cleaned' : 'projectAgent.handoff.retained')}{view}
    </header>
  </section>;
  return <section className="bot-handoff" data-status={status} data-card-id={card.cardId} data-reason-code={data.stoppedReason} aria-busy={pending} aria-label={title}>
    <header><span aria-hidden="true" /><strong title={title}>{title}</strong>
      <time dateTime={data.updatedAt} title={data.updatedAt}>{i18n.t(`projectAgent.handoff.${statusLabel}`)}</time>
    </header>
    <div className="bot-handoff-meta">
      {published ? <div>{i18n.t('projectAgent.handoff.published')} <code>{data.publishedBranch}</code></div>
        : landed ? <div>{i18n.t('projectAgent.handoff.landedOn')} <code>{hit}</code></div>
        : mismatch ? <>
          <div>{i18n.t('projectAgent.handoff.base')} <code>{data.expectedBaseBranch}</code>
            {data.baseRef !== data.expectedBaseBranch && <code>{data.baseRef}</code>}</div>
          <div>{i18n.t('projectAgent.handoff.current')} <code>{branch}</code>
            <span>{i18n.t('projectAgent.handoff.different')}</span>
            {dirty && <> · {i18n.t('projectAgent.handoff.summary', { modified: dirty.trackedModified ?? dirty.modifiedCount, untracked: dirty.untrackedFiles ?? dirty.untrackedCount })}</>}</div>
        </> : <div>{i18n.t('projectAgent.handoff.target')} <code>{branch}</code>
          {data.baseDiverged && data.baseRef && <>{i18n.t('projectAgent.handoff.base')} <code>{data.baseRef}</code></>}</div>}
    </div>
    {!published && !ready && <div className="bot-handoff-reason">{reasonText(data, i18n)}
      {data.baseWorktreePath && !landed && <> <code>{data.baseWorktreePath}</code></>}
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
        {actions}
        {!landed && !published && menu.length > 0 && <OverflowMenu zh={i18n.locale.startsWith('zh')}
          label={i18n.t('projectAgent.handoff.overflow')} items={menu} />}
      </>}
    </div>
    {error && <span role="alert">{error}</span>}
  </section>;
}
