import { useProjection } from '../state/useBotProjection';
import { FailureCard, ProjectionRail, Receipt } from './ProjectionSurfaces';
import { activeFailedAttempts, filterRowsForProjection, isRenderableBotCard, partitionAnchoredAttempts, partitionAnchoredExceptionReceipts } from '../state/projectionAnchoring';
import { HandoffReceiptScope } from './HandoffReceiptScope';
import { conversationRuntimeKind, conversationRuntimeManifestId } from '../state/frozenRuntime';
import { executorKindFromRuntime, FrozenExecutorBadge } from '../ExecutorIcon';
import { BOT_CONTEXT_BOUNDARY_KIND, type InputDraftTaskRef } from '@peer-agent/protocol';
import type { I18nRuntime } from '@peer-agent/i18n';
import type { BotAvatar as BotAvatarModel } from '@peer-agent/protocol';
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { TaskConversationRequest } from '../state/taskConversationState';
import {
  formatConversationSeparator,
  repliedUserIds,
  type BotChatMessage,
  type ConversationRow,
  type BotToolRound,
} from '../state/botConversationState';
import { BotAvatar } from '../BotAvatar';
import type { BotAvatarMood } from '../state/botAvatarState';
import { MatterFailureReceipt } from '../matter/MatterFailureReceipt';
import { MatterDeliveryCard } from '../matter/MatterDeliveryCard';
import { VerificationReceipt } from '../matter/VerificationReceipt';
import { ChatGate } from '../matter/DecisionGateCard';
import { MatterCandidateReviewCard } from '../matter/MatterCandidateReviewCard';
import type { MatterTarget } from '../state/botNavigationState';
import { CardView } from './CardView';
import { ReplyBubble } from './ReplyBubble';
import { UserBubble } from './UserBubble';
import { ConversationRow as ConversationRowView } from './ConversationRow';
import { conversationRowKey, useConversationWindow } from './useConversationWindow';
import { showConversationLatest } from '../state/conversationWindow';
import { ContinuousReply } from './ContinuousReply';
import { conversationRowShowsAuthor, replyRowContains, replyRowRunning, replyRowMood, type BotConversationViewRow } from '../state/botReplyContinuity';
import { isActivityRunning } from '../state/botActivityState';
import { useLiveToolReveal } from './useLiveToolReveal';
import { ReplyAnchors } from './ReplyAnchors';
import { PeerIcon } from '../../ui/icons';
import type { ProjectAgentActivity } from '@peer-agent/protocol';
import { replyAnchorsForMessages, replyReferencesForRows, type ReplyAnchor } from '../state/replyReferenceState';
import { indexBotReplyThreads, replyThreadForRow, type BotReplyThreadIndex } from '../state/replyThreadState';
import { useMessageHighlight } from './useMessageHighlight';
import { BotNarration } from './BotNarration';
import type { BotNarrationSegment } from '../state/botNarrationState';
import { ReplyContext } from './ReplyContext';
import { AgentActivityRow } from './AgentActivityRow';
import { threadTaskReferences, type BotWorkIndex } from '../state/botWorkState';
import { RecoveryHistory } from './RecoveryHistory';
import { isRetiredRecovery, agentFailurePresentation } from '../state/recoveryPresentation';

function messageAvatarRuntime(row: BotConversationViewRow, fallback: {
  executorKind: string;
  runtimeManifestId: string | null;
}) {
  const kind = conversationRuntimeKind(row);
  if (!kind) return fallback;
  const manifest = conversationRuntimeManifestId(row);
  return {
    executorKind: executorKindFromRuntime(kind, manifest),
    runtimeManifestId: kind === 'peer' ? null : manifest,
  };
}

export function BotMessageList({
  receiptScope,
  workspaceId,
  readingIdentity = workspaceId, historyRevision,
  rememberReading, canRememberReading, detached, onFollowLatest, actionsReady = true,
  workIndex,
  avatar,
  label,
  avatarMood,
  executorKind = 'peer',
  runtimeManifestId = null,
  rows: sourceRows,
  ready, locateMessage,
  hasOlder = false,
  olderError = false,
  onLoadOlder, onLoadNewer,
  highlightedId,
  highlightRequestId = 0,
  i18n,
  onJump,
  onQuote,
  onRetry,
  onDiscard,
  onRestoreToDraft,
  onLocateSession,
  onCiteToBot,
  onOpenMatter,
  onOpenMatterEvidence,
  onOpenDetails,
  onOpenReplyThread,
  onOpenPage,
  expandedReplyId,
  replyThreads,
  expandedReplyThreadId,
  followRequestId = 0,
  onReload = () => {},
  focusTaskRequest = null,
  trailing = null,
  emptyContent,
  leading = null,
}: {
  readonly workspaceId: string;
  readonly receiptScope: object;
  readonly readingIdentity?: string;
  readonly historyRevision?: number;
  readonly rememberReading?: (anchorId?: string) => void;
  readonly canRememberReading?: () => boolean;
  readonly detached?: boolean;
  readonly onFollowLatest?: () => void;
  readonly actionsReady?: boolean;
  readonly workIndex: BotWorkIndex;
  readonly avatar: BotAvatarModel;
  readonly label: string;
  readonly avatarMood: BotAvatarMood;
  readonly executorKind?: string;
  readonly runtimeManifestId?: string | null;
  readonly rows: readonly BotConversationViewRow[];
  readonly ready: boolean;
  readonly locateMessage: (id: string, pages: number, active: () => boolean) => Promise<boolean>;
  readonly followRequestId?: number;
  readonly onReload?: () => void;
  readonly hasOlder?: boolean;
  readonly olderError?: boolean;
  readonly onLoadNewer?: () => Promise<void>;
  readonly onLoadOlder?: () => Promise<void>;
  readonly highlightedId: string | null;
  readonly highlightRequestId?: number;
  readonly i18n: I18nRuntime;
  readonly onJump: (messageId: string) => void;
  readonly onQuote?: (messageId: string, excerpt: string) => void;
  readonly onRetry: (inputId: string) => void;
  readonly onDiscard?: (inputId: string) => Promise<import('@peer-agent/protocol').ProjectInputMutationResult> | void;
  readonly onRestoreToDraft?: (inputId: string) => Promise<import('@peer-agent/protocol').ProjectInputMutationResult> | void;
  readonly onLocateSession: (sessionId: string) => void;
  readonly onCiteToBot?: (ref: InputDraftTaskRef, prefillText?: string) => void;
  readonly onOpenMatter?: (matter: MatterTarget) => void;
  readonly onOpenMatterEvidence?: (reference: string) => void;
  readonly onOpenDetails?: (replyId: string) => void;
  readonly onOpenReplyThread?: (messageId: string) => void;
  readonly onOpenPage?: (pageId: string) => void;
  readonly expandedReplyId?: string | null;
  readonly replyThreads?: BotReplyThreadIndex;
  readonly expandedReplyThreadId?: string | null;
  readonly focusTaskRequest?: TaskConversationRequest | null;
  /** Sits with the latest line. Kept inside the thread so the unused scroll area cannot open a gap above it. */
  readonly emptyContent?: ReactNode;
  readonly trailing?: ReactNode;
  /** First item in the scroller. It moves with the thread instead of pinning above it. */
  readonly leading?: ReactNode;
}) {
  const projection = useProjection();
  const snapshot = projection?.snapshot;
  const attempts = useMemo(() => activeFailedAttempts(snapshot), [snapshot]);
  const rows = useMemo(() => filterRowsForProjection(sourceRows, snapshot), [sourceRows, snapshot]);
  const matterOriginAnchors = useMemo(() => {
    const anchorsMap = new Map<string, string>();
    for (const session of workIndex.byId.values()) {
      if (session.matterId && session.anchorMessageId && !anchorsMap.has(session.matterId)) {
        anchorsMap.set(session.matterId, session.anchorMessageId);
      }
    }
    return anchorsMap;
  }, [workIndex]);
  const anchoredReceipts = useMemo(
    () => partitionAnchoredExceptionReceipts(rows, snapshot, matterOriginAnchors),
    [rows, snapshot, matterOriginAnchors],
  );
  const hasAnyExceptionReceipts = anchoredReceipts.beforeFirstRow.length > 0
    || anchoredReceipts.afterRowId.size > 0
    || anchoredReceipts.trailing.length > 0;
  const anchoredAttempts = useMemo(() => partitionAnchoredAttempts(rows, attempts), [rows, attempts]);
  const author = <div className="bot-message-author"><BotAvatar avatar={avatar} label={label} workspaceId={workspaceId}
    executorKind={executorKind} runtimeManifestId={runtimeManifestId}/><span>{label}</span></div>;
  const rowFailures = (row: BotConversationViewRow) => {
    if (row.type !== 'message' || row.message.kind !== 'user_input') return null;
    const matched = anchoredAttempts.byRowId.get(row.message.id);
    return matched?.length ? matched.map(a => <FailureCard key={a.attemptId} attempt={a} author={author}/>) : null;
  };
  const rowReceipts = (row: BotConversationViewRow) => {
    const id = row.type === 'separator' ? row.id : row.type === 'reply' ? row.id : row.message.id;
    const matched = anchoredReceipts.afterRowId.get(id);
    return matched?.length ? matched.map(m => <Receipt key={m.resultId} item={m} open={onOpenMatter} author={author}/>) : null;
  };
  const emptyThreadFailures = anchoredAttempts.unmatchedEmptyThread.map(a => <FailureCard key={a.attemptId} attempt={a} author={author}/>);
  const activeReplyActivity = useMemo(
    () => rows.find(row => row.type === 'reply' && isActivityRunning(row.activity ?? null)),
    [rows],
  );
  const showToolMood = useLiveToolReveal(activeReplyActivity?.type === 'reply' ? activeReplyActivity.activity : undefined);
  const loadingOlderRef = useRef(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const rowKeys = useMemo(() => new Set(rows.map(conversationRowKey)), [rows]);
  const previousRows = useRef({ keys: rowKeys, followRequestId });
  const followingNewInput = previousRows.current.followRequestId !== followRequestId;
  useLayoutEffect(() => { previousRows.current = { keys: rowKeys, followRequestId }; }, [rowKeys, followRequestId]);
  const scroll = useConversationWindow(rows, highlightedId, highlightRequestId, followRequestId, { identity: readingIdentity, historyRevision, ready, hasOlder, locateMessage, rememberReading, canRememberReading, detached, onFollowLatest, onLoadNewer, preserveMessageId: expandedReplyId ?? expandedReplyThreadId });
  const focusedRequest = useRef<{ key: string; epoch: number; done: boolean } | null>(null);
  const focusKey = focusTaskRequest?.messageId ? `${workspaceId}:${focusTaskRequest.id}:${focusTaskRequest.messageId}:${focusTaskRequest.cardId}` : null;
  if (focusKey && focusedRequest.current?.key !== focusKey) focusedRequest.current = { key: focusKey, epoch: scroll.navigationEpoch, done: false };
  const taskMessageVisible = scroll.visibleRows.some(row => replyRowContains(row, focusTaskRequest?.messageId));
  useEffect(() => {
    if (!focusTaskRequest?.messageId || !taskMessageVisible) return;
    const request = focusedRequest.current;
    if (!request || request.done || request.epoch !== scroll.navigationEpoch) return;
    const root = scroll.scrollerRef.current;
    const message = root?.querySelector<HTMLElement>(`#${CSS.escape(`bot-msg-${focusTaskRequest.messageId}`)}`);
    const card = focusTaskRequest.cardId
      ? message?.querySelector<HTMLElement>(`[data-card-id="${CSS.escape(focusTaskRequest.cardId)}"] button:not(:disabled)`)
      : null;
    const target = card ?? message;
    if (target) { request.done = true; if (!card) target.tabIndex = -1; target.focus({ preventScroll: true }); }
  }, [focusTaskRequest, taskMessageVisible, scroll.scrollerRef]);
  const highlighted = useMessageHighlight(highlightedId, highlightRequestId, scroll.visibleRows.some(row => replyRowContains(row, highlightedId)));
  const references = useMemo(() => replyReferencesForRows(rows), [rows]);
  const taskReferences = useMemo(() => threadTaskReferences(rows, workIndex), [rows, workIndex]);
  const messages = useMemo(() => rows.flatMap(
    row => row.type === 'reply' ? [...row.messages] : row.type === 'message' ? [row.message] : [],
  ), [rows]);
  const resolvedReplyThreads = useMemo(
    () => replyThreads ?? indexBotReplyThreads(messages, rows),
    [replyThreads, messages, rows],
  );
  const userLabel = i18n.t('projectAgent.chat.you');
  const anchors = useMemo(
    () => replyAnchorsForMessages(messages, { user: userLabel, bot: label }),
    [messages, userLabel, label],
  );
  const replied = useMemo(() => repliedUserIds(messages), [messages]);
  const latestReply = useMemo(() => {
    for (let index = rows.length - 1; index >= 0; index -= 1) {
      const row = rows[index];
      if (row && row.type !== 'separator' && row.message?.kind === 'agent_reply'
        && (row.type !== 'reply' || !replyRowRunning(row))) return row;
    }
    return undefined;
  }, [rows]);
  const loadOlder = async () => {
    if (!onLoadOlder || loadingOlderRef.current) return;
    loadingOlderRef.current = true;
    setLoadingOlder(true);
    scroll.holdPosition();
    try { await onLoadOlder(); }
    finally {
      requestAnimationFrame(() => {
        loadingOlderRef.current = false;
        setLoadingOlder(false);
      });
    }
  };

  return (
    <div className="bot-thread-shell">
    {scroll.referenceStatus !== 'none' ? <div className="bot-thread-feedback" role="status">
      <p>{i18n.t(scroll.referenceStatus === 'loading' ? 'resources.locating' : 'resources.sourceUnavailable')}</p>
      {scroll.referenceStatus !== 'loading' ? <button type="button" onClick={() => void scroll.locateReference()}>{i18n.t('resources.retryRead')}</button> : null}
    </div> : null}
    {scroll.restoreStatus !== 'none' ? <div className="bot-thread-feedback" role="status">
      <p>{i18n.t(scroll.restoreStatus === 'loading' ? 'projectAgent.chat.restoringReading' : 'projectAgent.chat.readingUnavailable')}</p>
      {scroll.restoreStatus !== 'loading' ? <button type="button" onClick={() => void scroll.restoreReading()}>{i18n.t('projectAgent.chat.restoreReading')}</button> : null}
    </div> : null}
    <div
      className="bot-thread"
      data-reading={rows.length === 0 && !ready ? 'true' : undefined}
      data-single-system={rows.length === 1 && rows[0]?.type === 'message' && rows[0].message.kind === 'system_card'
        && !rows[0].message.cards.some(card => card.kind === 'familiarize') ? 'true' : undefined}
      ref={scroll.scrollerRef}
      role="log"
      tabIndex={0}
      aria-live="polite"
      aria-busy={loadingOlder || !ready}
      onWheel={scroll.onWheel} onTouchStart={scroll.onTouchStart} onTouchMove={scroll.onTouchMove}
      onPointerDown={scroll.onPointerDown} onKeyDown={scroll.onKeyDown}
      onScroll={(event) => {
        const node = event.currentTarget;
        scroll.onScroll();
        if (scroll.wantsOlder() && node.scrollTop < 48 && hasOlder && !olderError) {
          void loadOlder();
        }
      }}
    >
      {leading}
      {hasOlder ? (
        <button className="bot-thread-older" type="button" disabled={loadingOlder} onClick={() => void loadOlder()}>
          {i18n.t(olderError ? 'projectAgent.chat.olderFailed' : loadingOlder ? 'projectAgent.chat.loadingOlder' : 'projectAgent.chat.loadOlder')}
        </button>
      ) : null}
      <div className="bot-thread-origin" ref={scroll.originRef} />
      {rows.length === 0 ? emptyContent : null}
      {!emptyThreadFailures.length && !hasAnyExceptionReceipts && rows.length === 0 ? (
        <div className={`bot-thread-empty${ready ? '' : ' is-reading'}`} role="status" aria-busy={!ready || undefined}>
          <BotAvatar avatar={avatar} label={label} workspaceId={workspaceId} mood={avatarMood}
            executorKind={executorKind} runtimeManifestId={runtimeManifestId} />
          <p className={ready ? undefined : 'bot-reading-shimmer'}>{i18n.t(ready ? 'projectAgent.chat.empty' : 'projectAgent.chat.loading')}</p>
        </div>
      ) : null}
      {scroll.view.before > 0 ? <div className="bot-thread-spacer" style={{ height: scroll.view.before }} /> : null}
      <HandoffReceiptScope scope={receiptScope} i18n={i18n} onOpenWork={onLocateSession}>
      {anchoredReceipts.beforeFirstRow.map(m => <Receipt key={m.resultId} item={m} open={onOpenMatter} author={author}/>)}
      {scroll.visibleRows.map((row) => (
        <ConversationRowView key={conversationRowKey(row)} rowKey={conversationRowKey(row)}
          settled={!(row.type === 'reply' && replyRowRunning(row))}
          entering={!previousRows.current.keys.has(conversationRowKey(row)) && row.type === 'message'
            && row.message.kind === 'user_input' && (['sending', 'received'].includes(row.message.pending ?? '') || followingNewInput)}
          className={`bot-thread-row${row.type === 'message' && isRetiredRecovery(row.message.cards) && !row.narration?.length ? ' is-recovery-history' : ''}`}>
        {conversationRowShowsAuthor(row) ? (
          <div className="bot-message-author"><BotAvatar {...messageAvatarRuntime(row, { executorKind, runtimeManifestId })} avatar={avatar} label={label} workspaceId={workspaceId}
            animate={row.type === 'reply' && replyRowRunning(row)} mood={row.type === 'reply' ? replyRowMood(row, { showToolMood }) : 'idle'} /><span>{label}</span></div>
        ) : null}
        {row.type === 'reply' ? (() => {
          const replyThread = replyThreadForRow(resolvedReplyThreads, row);
          const replyThreadExpanded = Boolean(
            expandedReplyThreadId
            && (replyRowContains(row, expandedReplyThreadId) || replyThread?.targetMessageId === expandedReplyThreadId),
          );
          return <ContinuousReply beforeProcessToggle={scroll.holdPosition} actionsReady={actionsReady} workspaceId={workspaceId} reply={row} referenceIds={references.get(row) ?? []}
            i18n={i18n} anchors={anchors} highlighted={replyRowContains(row, highlighted)} onJump={onJump} onQuote={onQuote}
            latest={row === latestReply} detailsExpanded={replyRowContains(row, expandedReplyId)}
            replyThread={replyThread} replyThreadExpanded={replyThreadExpanded} onOpenReplyThread={onOpenReplyThread}
            onReload={onReload} onOpenDetails={onOpenDetails} onOpenPage={onOpenPage} workIndex={workIndex} taskRows={taskReferences.get(row) ?? []} onOpenWork={onLocateSession} onCiteToBot={onCiteToBot} />;
        })() : row.type === 'separator' ? (
          <p key={row.id} className="bot-separator">{separatorText(row, i18n)}</p>
        ) : row.message.kind === BOT_CONTEXT_BOUNDARY_KIND ? (
          <div id={`bot-msg-${row.message.id}`} className="bot-context-boundary" role="separator"
            aria-label={i18n.t('globalBot.conversation.boundary')}>
            <span aria-hidden="true">{i18n.t('globalBot.conversation.boundary')}</span>
          </div>
        ) : row.message.kind === 'user_input' ? (
          <><FrozenExecutorBadge identity={row.message.meta.runtimeIdentity} /><UserBubble
            key={conversationRowKey(row)}
            message={row.message}
            workspaceId={workspaceId}
            attemptFailed={Boolean(anchoredAttempts.byRowId.get(row.message.id)?.length)}
            replied={replied.has(row.message.id) || Boolean(row.message.inputId && (replied.has(row.message.inputId) || replied.has(`input-${row.message.inputId}`)))}
            replyWait={row.replyWait}
            workIndex={workIndex}
            anchors={anchors}
            onJump={onJump}
            onQuote={onQuote ? (excerpt) => onQuote(row.message.id, excerpt) : undefined}
            highlighted={highlighted === row.message.id}
            i18n={i18n}
            onRetry={onRetry}
            onDiscard={onDiscard}
            onRestoreToDraft={onRestoreToDraft}
            onLocateSession={onLocateSession}
          /></>
        ) : row.message.kind === 'agent_turn' ? (
          <article className="bot-reply" id={`bot-msg-${row.message.id}`}>
            <BotNarration segments={row.narration ?? []} live={isActivityRunning(row.activity ?? null)} />
            <ReplyContext i18n={i18n} onOpenDetails={onOpenDetails ? () => onOpenDetails(row.message.id) : undefined} />
          </article>
        ) : row.message.kind === 'agent_activity' ? (
          row.message.agentActivity ? <AgentActivityRow messageId={row.message.id} activity={row.message.agentActivity} workIndex={workIndex} i18n={i18n} onOpen={onLocateSession} /> : null
        ) : row.message.kind === 'system_card' && row.message.cards[0]?.matterVerification ? (
          <VerificationReceipt label={label} receipt={row.message.cards[0].matterVerification} i18n={i18n} onOpen={onOpenMatter} />
        ) : row.message.kind === 'system_card' && row.message.cards[0]?.matterRunFailure ? (
          <MatterFailureReceipt receipt={row.message.cards[0].matterRunFailure} i18n={i18n} onOpen={onOpenMatter} />
        ) : row.message.kind === 'system_card' && row.message.cards[0]?.kind === 'decision_gate' ? (
          (() => {
            const gatePayload = row.message.cards[0].actions?.find(a => a.id === 'open_matter')?.payload;
            return <ChatGate workspaceId={workspaceId} payload={gatePayload}
              i18n={i18n} enabled={actionsReady} onOpen={onOpenMatter} />;
          })()
        ) : row.message.kind === 'system_card' && row.message.cards[0]?.matterCandidateReview ? (
          <MatterCandidateReviewCard receipt={row.message.cards[0].matterCandidateReview} i18n={i18n} onOpen={onOpenMatter} />
        ) : row.message.kind === 'system_card' && row.message.cards[0]?.matterDelivery && onOpenMatter ? (
          <MatterDeliveryCard workspaceId={workspaceId} anchor={row.message.cards[0].matterDelivery}
            i18n={i18n} onOpen={onOpenMatter} onEvidence={onOpenMatterEvidence} />
        ) : row.message.kind === 'system_card' ? (
          <SystemCard
            actionsReady={actionsReady}
            key={row.message.id}
            workspaceId={workspaceId}
            message={row.message}
            highlighted={highlighted === row.message.id}
            referenceIds={references.get(row) ?? []}
            activity={row.activity}
            processRounds={row.processRounds}
            narration={row.narration}
            anchors={anchors}
            onJump={onJump}
            onOpenDetails={onOpenDetails ? () => onOpenDetails(row.message.id) : undefined}
            workIndex={workIndex}
            onOpenWork={onLocateSession}
            onCiteToBot={onCiteToBot}
            welcome={rows.length === 1 && row.message.cards.some((card) => card.kind === 'familiarize')}
            avatar={avatar}
            label={label}
            avatarMood={avatarMood}
            executorKind={executorKind}
            runtimeManifestId={runtimeManifestId}
            i18n={i18n}
          />
        ) : (
          (() => {
            const replyThread = replyThreadForRow(resolvedReplyThreads, row);
            const replyThreadExpanded = Boolean(
              expandedReplyThreadId
              && (row.message.id === expandedReplyThreadId || replyThread?.targetMessageId === expandedReplyThreadId),
            );
            return <ReplyBubble
              beforeProcessToggle={scroll.holdPosition}
              actionsReady={actionsReady}
              key={row.message.id}
              workspaceId={workspaceId}
              message={row.message}
              anchors={anchors}
              narration={row.narration}
              highlighted={highlighted === row.message.id}
              referenceIds={references.get(row) ?? []}
              i18n={i18n}
              onJump={onJump}
              onQuote={onQuote ? (excerpt) => onQuote(row.message.id, excerpt) : undefined}
              latest={row === latestReply}
              detailsExpanded={replyRowContains(row, expandedReplyId)}
              onOpenDetails={onOpenDetails ? () => onOpenDetails(row.message.id) : undefined}
              replyThread={replyThread}
              replyThreadExpanded={replyThreadExpanded}
              onOpenReplyThread={onOpenReplyThread ? () => onOpenReplyThread(replyThread?.targetMessageId ?? row.message.id) : undefined}
              onOpenPage={onOpenPage}
              workIndex={workIndex}
              taskRows={taskReferences.get(row) ?? []}
              onOpenWork={onLocateSession}
              onCiteToBot={onCiteToBot}
            />;
          })()
        )}
        {rowFailures(row)}
        {rowReceipts(row)}
        </ConversationRowView>
      ))}
      </HandoffReceiptScope>
      {scroll.view.after > 0 ? (
        <div className="bot-thread-spacer" style={{ height: scroll.view.after }} />
      ) : null}
      {emptyThreadFailures}
      {anchoredReceipts.trailing.map(m => <Receipt key={m.resultId} item={m} open={onOpenMatter} author={author}/>)}
      {projection && <ProjectionRail/>}
      <div className="bot-thread-tail"  ref={scroll.tailRef}>{trailing}</div>
    </div>
    {showConversationLatest(detached, scroll.following, scroll.canScrollDown) ? <button type="button" className="bot-thread-latest" aria-label={i18n.t('projectAgent.chat.latest')} title={i18n.t('projectAgent.chat.latest')} onClick={scroll.followLatest}><PeerIcon name="chevronDown" size={18} /></button> : null}
    </div>
  );
}

function SystemCard({
  actionsReady,
  workspaceId,
  message,
  highlighted,
  referenceIds,
  welcome,
  anchors,
  onJump,
  onOpenDetails,
  workIndex,
  onOpenWork,
  onCiteToBot,
  activity,
  processRounds,
  narration = [],
  avatar,
  label,
  avatarMood,
  executorKind = 'peer',
  runtimeManifestId = null,
  i18n,
}: {
  readonly actionsReady: boolean;
  readonly workspaceId: string;
  readonly message: BotChatMessage;
  readonly highlighted: boolean;
  readonly referenceIds: readonly string[];
  readonly welcome: boolean;
  readonly onOpenDetails?: () => void;
  readonly workIndex: BotWorkIndex;
  readonly onOpenWork: (sessionId: string) => void;
  readonly onCiteToBot?: (ref: InputDraftTaskRef, prefillText?: string) => void;
  readonly activity?: ProjectAgentActivity;
  readonly processRounds?: readonly BotToolRound[];
  readonly narration?: readonly BotNarrationSegment[];
  readonly anchors: ReadonlyMap<string, ReplyAnchor>;
  readonly onJump: (id: string) => void;
  readonly avatar: BotAvatarModel;
  readonly label: string;
  readonly avatarMood: BotAvatarMood;
  readonly executorKind?: string;
  readonly runtimeManifestId?: string | null;
  readonly i18n: I18nRuntime;
}) {
  const renderableCards = message.cards.filter(isRenderableBotCard);
  const hasContent = message.content.trim().length > 0;
  if (!welcome && !narration.length && !activity && !processRounds?.length && !hasContent && renderableCards.length === 0) {
    return null;
  }
  const cards = renderableCards.length > 0
    ? renderableCards
    : hasContent
      ? [{ cardId: message.id, kind: 'system_card', content: message.content, actions: [] }]
      : [];
  const retired = cards.length > 0 && isRetiredRecovery(cards);
  return (
    <div className={`bot-system${message.cards.some(card => card.handoff) ? ' bot-system-handoff' : ''}${welcome ? ' bot-system-welcome' : ''}${highlighted ? ' is-anchored' : ''}`} id={`bot-msg-${message.id}`}>
      {welcome ? <BotAvatar avatar={avatar} label={label} workspaceId={workspaceId} mood={avatarMood}
        executorKind={executorKind} runtimeManifestId={runtimeManifestId} /> : null}
      <ReplyAnchors ids={referenceIds} anchors={anchors} i18n={i18n} onJump={onJump} />
      <BotNarration segments={narration} live={isActivityRunning(activity ?? null)} />
      {retired ? <RecoveryHistory messageKey={agentFailurePresentation(cards[0]).messageKey} createdAt={message.createdAt} highlighted={highlighted} i18n={i18n} onOpenDetails={onOpenDetails} />
        : <CardView actionsReady={actionsReady} workspaceId={workspaceId} cards={cards} i18n={i18n} workIndex={workIndex} onOpenWork={onOpenWork} onCiteToBot={onCiteToBot} />}
      {!welcome && !retired && (activity || processRounds?.length || cards.some(card => card.kind === 'agent_stopped' || card.kind === 'agent_unavailable')) ?
        <ReplyContext i18n={i18n} onOpenDetails={onOpenDetails} /> : null}
    </div>
  );
}

export function separatorText(
  row: Extract<ConversationRow, { type: 'separator' }>,
  i18n: I18nRuntime,
): string {
  return formatConversationSeparator(row, i18n);
}
