import { OverflowMenu, type OverflowMenuItem } from '../../app/components/OverflowMenu';
import { useContext, useRef, useState } from 'react';
import { HandoffReceiptContext } from './HandoffReceiptScope';
import type { I18nRuntime } from '@peer-agent/i18n';
import { handoffReason, type HandoffAction, type HandoffCard, type InputDraftTaskRef, type MatterPresentationV1 } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import type { BotChatCard } from '../state/botConversationState';

type HandoffFeedback = { readonly tone: 'info' | 'error'; readonly text: string };

function conflictBranchName(data: HandoffCard): string | undefined {
  const primary = data.deliveryMode === 'isolated_base_worktree'
    ? data.expectedBaseBranch || data.targetBranch
    : data.targetBranch || data.expectedBaseBranch;
  return primary?.trim() || data.baseRef?.trim() || undefined;
}

export function buildLeadBotConflictPrompt(
  data: HandoffCard,
  i18n: I18nRuntime,
  taskBranchFallback?: string,
): string {
  const zh = i18n.locale.startsWith('zh');
  const title = data.matterNumber ? `#${data.matterNumber} ${data.title}` : data.title;
  const taskBranch = data.taskBranch?.trim() || taskBranchFallback?.trim();
  const targetBranch = conflictBranchName(data);
  const files = Array.isArray(data.conflictFiles)
    ? data.conflictFiles.map(file => file.trim()).filter(Boolean)
    : [];
  const total = data.conflictFilesTotal ?? files.length;
  const remaining = Math.max(0, total - files.length);
  const fileSummary = files.length > 0
    ? `${files.join(zh ? '、' : ', ')}${remaining > 0 ? (zh ? `（另有 ${remaining} 个文件）` : ` (+${remaining} more)`) : ''}`
    : (zh ? '暂未获取到具体文件列表，请先检查冲突状态' : 'Conflicting file list unavailable; please inspect the conflict state first');
  if (zh) {
    return [
      '请帮我解决以下任务的合并冲突并合回目标分支：',
      `- 任务：${title}`,
      ...(taskBranch ? [`- 任务分支：${taskBranch}`] : []),
      ...(targetBranch ? [`- 目标/基线分支：${targetBranch}`] : []),
      `- 冲突文件：${fileSummary}`,
      '请检查冲突差异、完成安全解冲突与必要验证，并合回至目标分支。',
    ].join('\n');
  }
  return [
    'Please resolve the merge conflicts for this task and merge it into the target branch:',
    `- Task: ${title}`,
    ...(taskBranch ? [`- Task branch: ${taskBranch}`] : []),
    ...(targetBranch ? [`- Target/base branch: ${targetBranch}`] : []),
    `- Conflicting files: ${fileSummary}`,
    'Please inspect the conflicting diff, resolve conflicts safely with verification, and merge into the target branch.',
  ].join('\n');
}

function reasonText(data: HandoffCard, i18n: I18nRuntime) {
  const reason = handoffReason(data.stoppedReason);
  if (reason === 'conflict') {
    const target = conflictBranchName(data);
    if (data.conflictFiles?.length) {
      return target
        ? i18n.t('projectAgent.handoff.filesForBranch', { branch: target })
        : i18n.t('projectAgent.handoff.files');
    }
    return target
      ? i18n.t('projectAgent.handoff.unknownFilesForBranch', { branch: target })
      : i18n.t('projectAgent.handoff.unknownFiles');
  }
  if (reason === 'ready') return null;
  if (reason !== 'dirty' || !data.dirtySummary) return i18n.t(`projectAgent.handoff.${reason}`);
  const { modifiedCount: modified, untrackedCount: untracked, unfinishedGitOp: operation } = data.dirtySummary;
  if (operation) return i18n.t(modified || untracked ? 'projectAgent.handoff.both' : 'projectAgent.handoff.operation', { modified, untracked, operation });
  return i18n.t('projectAgent.handoff.counts', { modified, untracked });
}

export function HandoffCardView({ card, workspaceId, i18n, disabled, onOpenWork, onCiteToBot, taskBranch, taskStatus, anchorMessageId, presentation, workspaceBinding, refresh }: {
  card: BotChatCard;
  workspaceId: string;
  i18n: I18nRuntime;
  disabled: boolean;
  onOpenWork?: (sessionId: string) => void;
  onCiteToBot?: (ref: InputDraftTaskRef, prefillText?: string) => void;
  taskBranch?: string;
  taskStatus?: InputDraftTaskRef['status'];
  anchorMessageId?: string;
  presentation?: MatterPresentationV1;
  workspaceBinding?: 'git_worktree' | 'in_place';
  refresh: () => Promise<void>;
}) {
  const showReceipt = useContext(HandoffReceiptContext);
  const [closed, setClosed] = useState<{sessionId: string; questionId: string}>();
  const [copied, setCopied] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [pending, setPending] = useState(false);
  const [feedback, setFeedback] = useState<HandoffFeedback | null>(null);
  const operation = useRef<{ key: string; id: string; busy: boolean } | null>(null);
  const { sessionId, questionId } = card.refs ?? {};
  const data = card.handoff;
  if (!data || !sessionId || !questionId) return <p role="status">{i18n.t('projectAgent.handoff.unavailable')}</p>;
  // ADR 164 L4 bypass: non-git_worktree (in_place) tasks never render a Git merge handoff card.
  if (workspaceBinding === 'in_place') return null;
  if (presentation && !presentation.actions.some(a =>
    a.kind === 'merge_worktree'
    || a.kind === 'inspect_dirty_worktree'
    || a.kind === 'ask_worker_commit'
    || a.kind === 'discard_worktree',
  ) && data.status !== 'already_landed' && data.status !== 'published_branch') {
    return null;
  }
  const mergeAction = presentation?.actions.find(a => a.kind === 'merge_worktree');
  const dirtyWorktree = presentation?.attentionFlags.includes('uncommitted_worktree_changes')
    || handoffReason(data.stoppedReason) === 'dirty';
  const mergeBlockedByPresentation = Boolean(mergeAction && !mergeAction.enabled) || dirtyWorktree;
  const ready = data.actions.includes('merge_now') && !mergeBlockedByPresentation;
  const conflict = handoffReason(data.stoppedReason) === 'conflict';
  const landed = data.status === 'already_landed';
  const published = data.status === 'published_branch';
  if ((closed?.sessionId === sessionId && closed.questionId === questionId) || data.status === 'closed_external') return null;
  const mismatch = data.branchMismatch && !conflict && !landed && !published;
  const status = landed ? 'already_landed' : published ? 'published_branch'
    : data.status === 'delivered' ? 'delivered' : data.status === 'repairing' ? 'repairing'
    : data.status === 'discarded' ? 'discarded' : data.status === 'failed' ? 'failure'
    : ready ? 'ready' : conflict ? 'conflict' : 'paused';
  const hit = data.alreadyLandedOn?.ref;
  const statusLabel = landed && hit && hit !== data.baseRef && hit !== data.expectedBaseBranch ? 'landedElsewhere' : status;
  const title = data.matterNumber ? `#${data.matterNumber} ${data.title}` : data.title;
  const files = conflict && Array.isArray(data.conflictFiles) ? data.conflictFiles.slice(0, 5) : [];
  const remaining = (data.conflictFilesTotal ?? data.conflictFiles?.length ?? 0) - files.length;
  const canResolveInTask = data.actions.includes('resolve_conflict_in_task');
  const showAskLeadBotPrimary = conflict && !canResolveInTask && Boolean(onCiteToBot);
  const busy = disabled || pending;
  const askLeadBot = () => {
    if (busy || !onCiteToBot) return;
    onCiteToBot(
      {
        sessionId,
        title,
        status: taskStatus ?? 'completed',
        ...(anchorMessageId ? { anchorMessageId } : {}),
      },
      buildLeadBotConflictPrompt(data, i18n, taskBranch),
    );
    setFeedback({ tone: 'info', text: i18n.t('projectAgent.handoff.leadBotDrafted') });
  };
  const act = async (action: HandoffAction, cleanupWorktree = false) => {
    if (busy || operation.current?.busy || !data.actions.includes(action)) return;
    if (action === 'discard_changes' && !confirming) { setConfirming(true); return; }
    // Only transport uncertainty retries the same operation identity.
    const key = JSON.stringify([card.cardId, action, cleanupWorktree, data.targetBranch, data.targetTip, data.baseBranchTip]);
    const id = operation.current?.key === key ? operation.current.id : crypto.randomUUID();
    operation.current = { key, id, busy: true };
    setPending(true);
    setFeedback(null);
    try {
      const result = await clientApi.projectAgentActHandoffCard({
        workspaceId, sessionId, questionId, cardId: card.cardId, action, operationId: id,
        ...(data.targetBranch ? { expectedTargetBranch: data.targetBranch } : {}),
        ...(data.targetTip ? { expectedTargetTip: data.targetTip } : {}),
        ...(action === 'mark_already_landed' ? { cleanupWorktree } : {}),
        ...(action === 'discard_changes' ? { confirmDiscard: true } : {}),
      });
      operation.current = null;
      if (action === 'mark_already_landed' && result.ok && result.status === 'closed_external') {
        setClosed({sessionId, questionId});
        showReceipt?.({ sessionId, cardId: card.cardId, result });
      }
      const category = !result.ok ? handoffReason(result.reason ?? result.stoppedReason) : null;
      const gentleRefresh = category === 'changed' || category === 'stale';
      await refresh();
      if (!result.ok && result.status !== 'stopped' && category) {
        setFeedback({
          tone: gentleRefresh ? 'info' : 'error',
          text: i18n.t(`projectAgent.handoff.${category}`),
        });
      }
    } catch {
      if (operation.current) operation.current.busy = false;
      setFeedback({ tone: 'error', text: i18n.t('projectAgent.chat.actionFailed') });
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
  if (conflict && canResolveInTask && onCiteToBot) {
    menu.push({ key: 'ask_lead_bot', label: i18n.t('projectAgent.handoff.ask_lead_bot'), disabled: busy, onSelect: askLeadBot });
  }
  if (conflict) add('publish_branch_for_pr', i18n.t('projectAgent.handoff.publish_branch_for_pr'));
  add('mark_already_landed', i18n.t('projectAgent.handoff.externalClean'), true);
  add('mark_already_landed', i18n.t('projectAgent.handoff.externalClose'));
  if (mismatch) add('defer', i18n.t('projectAgent.handoff.later'));
  if (!conflict && !ready && onOpenWork) menu.push({ key: 'view', label: i18n.t('projectAgent.handoff.view'), onSelect: () => onOpenWork(sessionId) });
  if (mismatch) add('discard_changes', i18n.t('projectAgent.handoff.discard_changes'));
  const openOrCopy = async () => {
    try {
      if (data.compareUrl && /^https:\/\/(github|gitlab)\.com\//.test(data.compareUrl)) {
        if (!(await clientApi.openBrowserExternal(data.compareUrl)).ok) setFeedback({ tone: 'error', text: i18n.t('projectAgent.chat.actionFailed') });
      } else if (data.publishedBranch) {
        await navigator.clipboard.writeText(data.publishedBranch);
        setCopied(true);
      }
    } catch { setFeedback({ tone: 'error', text: i18n.t('projectAgent.chat.actionFailed') }); }
  };
  const dirty = data.dirtySummary;
  const branch = (conflict ? conflictBranchName(data) : data.targetBranch) || i18n.t('projectAgent.handoff.unknownTarget');
  const actions = landed ? <>{close(true)}{close(false)}{view}</>
    : published ? <><button type="button" onClick={() => void openOrCopy()}>
      {i18n.t(data.compareUrl ? 'projectAgent.handoff.open' : copied ? 'projectAgent.handoff.copied' : 'projectAgent.handoff.copy')}
    </button>{close(true)}{feedback?.tone === 'error' && close(false)}</>
    : conflict ? <>
      {canResolveInTask
        ? button('resolve_conflict_in_task')
        : showAskLeadBotPrimary && <button type="button" data-action="ask_lead_bot" disabled={busy} onClick={askLeadBot}>
            {i18n.t('projectAgent.handoff.ask_lead_bot')}
          </button>}
      {button('handle_manually')}{button('discard_changes')}
    </>
    : mismatch ? <>{data.canMergeToBaseBranch && button('merge_to_base_branch', i18n.t('projectAgent.handoff.merge_to_base_branch', { branch: data.expectedBaseBranch ?? '' }))}
      {publish}{button('recheck_target')}</>
    : ready ? <>{button('merge_now')}{button('defer')}</>
    : dirtyWorktree ? <>
      {mergeAction && !mergeAction.enabled ? (
        <button type="button" data-action="merge_now" disabled title={mergeAction.blockedReason?.[i18n.locale.startsWith('zh') ? 'zh' : 'en']}>
          {mergeAction.label[i18n.locale.startsWith('zh') ? 'zh' : 'en']}
        </button>
      ) : null}
      {onOpenWork && <button type="button" data-action="inspect_dirty_worktree" disabled={busy} onClick={() => onOpenWork(sessionId)}>
        {i18n.locale.startsWith('zh') ? '查看未提交差异' : 'Inspect uncommitted diff'}
      </button>}
      {onCiteToBot && <button type="button" data-action="ask_worker_commit" disabled={busy} onClick={() => {
        onCiteToBot(
          { sessionId, title, status: taskStatus ?? 'completed', ...(anchorMessageId ? { anchorMessageId } : {}) },
          i18n.locale.startsWith('zh')
            ? `请检查任务「${title}」工作树里的未提交改动并补做干净的 Git commit。`
            : `Please inspect uncommitted worktree changes for "${title}" and create a clean Git commit.`,
        );
      }}>{i18n.locale.startsWith('zh') ? '让 Worker 补提交' : 'Ask worker to commit'}</button>}
      {button('discard_changes')}
      {button('recheck_target')}
    </>
    : <>{button('recheck_target')}{publish}{button('defer', i18n.t('projectAgent.handoff.later'))}</>;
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
          {data.baseDiverged && data.baseRef && data.baseRef !== branch && <>{i18n.t('projectAgent.handoff.base')} <code>{data.baseRef}</code></>}</div>}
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
    {feedback && (feedback.tone === 'info'
      ? <span className="bot-handoff-notice" role="status">{feedback.text}</span>
      : <span role="alert">{feedback.text}</span>)}
  </section>;
}
