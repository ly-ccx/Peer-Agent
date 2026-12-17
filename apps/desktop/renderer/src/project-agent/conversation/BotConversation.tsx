import { BotProjectMaterials } from './BotProjectMaterials';
import { displayShortcut, useDesktopShortcutHandler, useDesktopShortcuts } from '../../app/state/desktopShortcuts';
import { interactionLayers } from '../../app/components/interactionLayers';
import { BrowserEvidenceContext } from './BrowserEvidenceLink';
import { GlobalBotModelConnection } from './GlobalBotModelConnection';
import type { I18nRuntime } from '@peer-agent/i18n';
import { BOT_CONTEXT_BOUNDARY_KIND, generateAvatar, isGlobalBotProfile, type BotProfile, type BotAvatar as BotAvatarModel, type InputDraftTaskRef, type InputDraftValue, type RuntimeBinding } from '@peer-agent/protocol';
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { clientApi } from '../../clientApi';
import { PeerIcon } from '../../ui/icons/PeerIcon';
import type { BotInspect } from '../drawer/agentProcess';
import type { BotAvatarMood } from '../state/botAvatarState';
import { relatedReplyDetailIds, replyRowContains, replyRowMood, replyRowRunning, type BotReplyRow } from '../state/botReplyContinuity';
import { previousReplyTurnId } from '../state/continuousReplyTrace.ts';
import { useContinuousReplyTrace } from '../state/useContinuousReplyTrace.ts';
import { useLiveToolReveal } from './useLiveToolReveal';
import { quoteRefsFor } from '../state/botConversationState';
import { replyDetailsRow } from '../state/botActivityState';
import { useReplyDetailsRow } from '../state/useReplyDetailsRow';
import { ReplyDetails } from './ReplyDetails';
import { ReplyThreadDrawer } from './ReplyThreadDrawer';
import { indexBotReplyThreads, replyThreadForMessage, resolveReplyThreadOrigin } from '../state/replyThreadState';
import { BotDocumentPreview } from './BotDocumentPreview';
import { ProjectionContext, useBotProjection } from '../state/useBotProjection';
import { ProjectionBar } from './ProjectionSurfaces';
import { useBotConversation } from '../state/useBotConversation';
import type { BotModelsControlState } from '../state/useBotModels';
import type { BotWorkIndex } from '../state/botWorkState';
import { BotWorkPanel } from './BotWorkPanel';
import { CanvasWorkspaceContext } from '../../chat/components/markdown/inlineCanvasRelay';
import { BotConversationComposer, type CiteTaskRequest } from './BotConversationComposer';
import { ConversationHandoffLink } from './ConversationRuntimeControls';
import { BotSwitchScope, useSelectedBotSwitchView } from '../state/useBotSwitchView';
import type { MatterTarget } from '../state/botNavigationState';
import type { WorkPanelFocusRequest } from '../state/botWorkPanelState';
import { useBotRuntimeEntries } from '../botChannelCatalog';
import { botAvatarRuntimeProps, type BotAvatarRuntimeProps } from '../botChannelBadge';
import { BotMessageList } from './BotMessageList';
import { GlobalConciergeContext } from './GlobalConciergeContext';
import { isProjectCreationCapability } from '../state/globalConcierge';
import { DirectToolApprovalCards, useDirectToolApprovalCards } from './DirectToolApprovalCards';
import { ObligationGrantList } from './ObligationGrantCard';
import { useObligationGrants } from '../state/useObligationGrants';
import { BotInputDeliveryControl, BotRecoveryControl } from './BotRecoveryControl';
import { suppressExecutionFailureBanner } from '../state/deliveryBanner';
import { resolveCatTheme } from '../botCatParts';
import { BotInputContext } from './BotInputContext';
import '../styles/bot-conversation.css';
import { taskConversationContext, type TaskConversationContext, type TaskConversationRequest } from '../state/taskConversationState';

type BotConversationProps = Omit<Parameters<typeof BotConversationContent>[0], 'activeConversationId' | 'onOpenThread' | 'focusOnThreadOpen'> & {
  readonly openConversationRequest?: { readonly workspaceId: string; readonly conversationId: string; readonly token: number } | null;
  readonly seenConversationToken?: { current: number | undefined };
};

export function BotConversation({ openConversationRequest, seenConversationToken, ...props }: BotConversationProps) {
  const [selection, setSelection] = useState<{ workspaceId: string; id: string; focus: boolean }>();
  const [epoch, setEpoch] = useState(0);
  const selectedId = selection?.workspaceId === props.workspaceId ? selection.id : undefined;
  const defaultConversationId = props.profile.activeConversationId || props.profile.agentConversationId;
  const currentConversationId = selectedId ?? defaultConversationId;
  const siblingId = !props.logicalConversationId && currentConversationId && currentConversationId !== props.profile.agentConversationId ? currentConversationId : undefined;
  const { slot } = useSelectedBotSwitchView(siblingId ? props.workspaceId : null, siblingId, true);
  useEffect(() => {
    const request = openConversationRequest;
    if (!request || request.workspaceId !== props.workspaceId || !request.conversationId) return;
    if (seenConversationToken?.current === request.token) return;
    if (seenConversationToken) seenConversationToken.current = request.token;
    setSelection({ workspaceId: props.workspaceId, id: request.conversationId, focus: true });
    setEpoch((value) => value + 1);
  }, [openConversationRequest, props.workspaceId, seenConversationToken]);
  const content = <BotConversationContent key={`${siblingId ?? props.workspaceId}:${epoch}`} {...props}
    activeConversationId={siblingId} focusOnThreadOpen={selection?.focus === true && selectedId !== undefined}
    onOpenThread={(id, focus = false) => setSelection({ workspaceId: props.workspaceId, id, focus })} />;
  return siblingId ? <BotSwitchScope.Provider value={slot}>{content}</BotSwitchScope.Provider> : content;
}

function BotConversationContent({
  workspaceId,
  viewing = true,
  workIndex,
  profile,
  modelControls,
  avatar,
  label,
  avatarMood,
  i18n,
  onReplyArrived,
  onReplyPresenceChange,
  onLocateSession,
  onOpenWorkSession,
  onOpenDocuments,
  onOpenPage,
  onOpenAutomations,
  wideWorkPanelPreference,
  onWideWorkPanelPreference,
  onDismissWorkFocus,
  onOpenProviders,
  onOpenRuntimes,
  hasModel = false,
  onModelConnected,
  onOpenProjectBot,
  onOpenManagement,
  onInspect,
  focusMessageId = null,
  focusRequestId = 0,
  contextSessionId = null,
  onTaskContext,
  onTaskConversation,
  taskRequest = null,
  replyDetailsId = null,
  replyDetailsTarget = null,
  expandedReplyId,
  onCloseReplyDetails,
  replyThreadId = null,
  replyThreadTarget = null,
  expandedReplyThreadId = null,
  onCloseReplyThread,
  onReplyThreadCount,
  workPanelTarget = null,
  projectMaterialsTarget,
  suppressWorkPanel,
  onCloseMatterPane,
  coverWorkPanel,
  onRevealWorkPanel,
  newConversationTarget = null,
  taskWorkspace,
  matterPane,
  matterDetail,
  matterDetailFull = false,
  selectedMatterId,
  onOpenMatter,
  historyTotal = 0,
  focusRequest = null,
  citeRequest = null,
  onCiteToBot,
  onRefreshWork,
  activeRuntimeBinding = null,
  onAvatarRuntime,
  botId, logicalConversationId, activeConversationId,
  focusOnThreadOpen,
  onOpenThread,
}: {
  readonly workspaceId: string;
  readonly viewing?: boolean;
  readonly workIndex: BotWorkIndex;
  readonly profile: BotProfile;
  readonly modelControls: BotModelsControlState;
  readonly avatar: BotAvatarModel;
  readonly label: string;
  readonly avatarMood: BotAvatarMood;
  readonly i18n: I18nRuntime;
  readonly onReplyArrived?: (workspaceId: string) => void;
  readonly onReplyPresenceChange?: (workspaceId: string, mood: BotAvatarMood | null) => void;
  readonly onLocateSession: (sessionId: string) => void;
  /** Opens a task that was chosen inside the work panel. Does not reopen that panel. */
  readonly onOpenWorkSession?: (sessionId: string) => void;
  readonly onOpenDocuments?: (trigger: HTMLButtonElement) => void;
  readonly onOpenPage?: (pageId: string) => void;
  readonly onOpenAutomations: (trigger: HTMLButtonElement, automationId?: string) => void;
  readonly wideWorkPanelPreference?: boolean | 'docked';
  readonly onWideWorkPanelPreference?: (open: boolean) => void;
  readonly onDismissWorkFocus?: () => void;
  readonly onOpenProviders?: () => void;
  readonly onOpenRuntimes?: (trigger?: HTMLElement) => void;
  readonly hasModel?: boolean;
  readonly onModelConnected?: () => Promise<void>;
  readonly onOpenProjectBot?: (workspaceId: string, toolCallId: string) => Promise<boolean>;
  readonly onOpenManagement: (objectiveId?: string) => void;
  readonly onInspect?: (inspect: BotInspect) => void;
  readonly focusMessageId?: string | null;
  readonly focusRequestId?: number;
  readonly contextSessionId?: string | null;
  readonly onTaskContext?: (context: TaskConversationContext | null) => void;
  readonly onTaskConversation: (request: Omit<TaskConversationRequest, 'id'>) => void;
  readonly taskRequest?: TaskConversationRequest | null;
  readonly replyDetailsId?: string | null;
  readonly replyDetailsTarget?: HTMLElement | null;
  readonly expandedReplyId?: string | null;
  readonly onCloseReplyDetails?: () => void;
  readonly replyThreadId?: string | null;
  readonly replyThreadTarget?: HTMLElement | null;
  readonly expandedReplyThreadId?: string | null;
  readonly onCloseReplyThread?: () => void;
  readonly onReplyThreadCount?: (count: number | undefined) => void;
  readonly coverWorkPanel?: boolean;
  readonly onRevealWorkPanel?: () => void;
  readonly onCloseMatterPane?: () => void;
  readonly suppressWorkPanel?: boolean;
  readonly workPanelTarget?: HTMLElement | null;
  readonly projectMaterialsTarget?: HTMLElement | null;
  readonly newConversationTarget?: HTMLElement | null;
  readonly taskWorkspace?: ReactNode;
  readonly matterPane?: ReactNode;
  readonly matterDetail?: ReactNode;
  readonly matterDetailFull?: boolean;
  readonly selectedMatterId: string | null;
  readonly onOpenMatter: (target: MatterTarget) => void;
  readonly historyTotal?: number;
  readonly focusRequest?: WorkPanelFocusRequest | null;
  readonly citeRequest?: CiteTaskRequest | null;
  readonly onCiteToBot?: (ref: InputDraftTaskRef, prefillText?: string) => void;
  readonly onRefreshWork: () => Promise<void>;
  readonly activeRuntimeBinding?: RuntimeBinding | null;
  readonly onAvatarRuntime?: (runtime: BotAvatarRuntimeProps) => void;
  readonly botId?: string;
  readonly logicalConversationId?: string;
  readonly activeConversationId?: string;
  readonly focusOnThreadOpen: boolean;
  readonly onOpenThread: (id: string, focus?: boolean) => void;
}) {
  const global = isGlobalBotProfile(profile);
  const conversation = useBotConversation(workspaceId, viewing && !taskWorkspace && !matterPane, global, activeConversationId, logicalConversationId ?? profile.agentConversationId, logicalConversationId ?? profile.activeConversationId);
  const projection = useBotProjection(workspaceId, botId, logicalConversationId,
    viewing && !taskWorkspace && !matterPane && !conversation.detached && !activeConversationId, i18n.locale.startsWith('zh') ? 'zh' : 'en');
  const entries = useBotRuntimeEntries();
  const session = conversation.recovery.session;
  const runtimeOverride = useSyncExternalStore(
    (notify: () => void) => session.subscribe(notify),
    () => session.getSnapshot().draft.runtimeOverride ?? null,
  );
  const lockedRuntime = conversation.threadRuntime?.lockedRuntime ?? null;
  const draftBinding = runtimeOverride
    ?? (lockedRuntime ? null : conversation.threadRuntime?.runtimeCandidate ?? null);
  const channel = botAvatarRuntimeProps(profile, { activeRuntimeBinding, lockedRuntime, draftBinding, entries });
  const { executorKind, runtimeManifestId } = channel;
  useEffect(() => {
    onAvatarRuntime?.({ executorKind, runtimeManifestId });
  }, [executorKind, runtimeManifestId, onAvatarRuntime]);
  const visibleConversationId = activeConversationId ?? logicalConversationId ?? profile.agentConversationId;
  const waitingForModel = global && !hasModel;
  const connectInline = waitingForModel && conversation.status === 'ready'
    && !conversation.hasOlder && !conversation.messages.some(message => message.kind === 'user_input' || message.kind === 'agent_reply');
  // Only real running Activity can drive the active avatar; receipts stay on user bubbles.
  const activeReply = [...conversation.viewRows].reverse().find((row): row is BotReplyRow => row.type === 'reply' && replyRowRunning(row));
  const showToolMood = useLiveToolReveal(activeReply?.activity);
  const replyMood = activeReply ? replyRowMood(activeReply, { showToolMood }) : 'idle';
  useEffect(() => {
    onReplyPresenceChange?.(workspaceId, replyMood !== 'idle' || conversation.status === 'ready' ? replyMood : null);
  }, [workspaceId, conversation.status, replyMood, onReplyPresenceChange]);
  const lastReplyRef = useRef<string | null | undefined>(undefined);
  useEffect(() => {
    if (conversation.status !== 'ready') return;
    const replies = conversation.messages.filter((message) => message.kind === 'agent_reply');
    const lastId = replies[replies.length - 1]?.id ?? null;
    if (lastReplyRef.current !== undefined && lastId && lastId !== lastReplyRef.current) {
      onReplyArrived?.(workspaceId);
    }
    lastReplyRef.current = lastId;
  }, [conversation.status, conversation.messages, onReplyArrived, workspaceId]);
  const [highlightedId, setHighlightedId] = useState<string | null>(focusMessageId ?? null);
  const [highlightRequestId, setHighlightRequestId] = useState(0);
  useEffect(() => {
    if (focusMessageId) { setHighlightedId(focusMessageId); setHighlightRequestId(value => value + 1); }
  }, [focusMessageId, focusRequestId]);
  const setQuote = (quote: InputDraftValue['quote']) => conversation.recovery.session.edit({ quote });
  const citeToBot = useCallback((ref: InputDraftTaskRef, prefillText?: string) => {
    if (onCiteToBot) {
      onCiteToBot(ref, prefillText);
    } else {
      const current = session.getSnapshot().draft;
      const existing = current.taskRefs ?? [];
      const alreadyCited = existing.some((item) => item.sessionId === ref.sessionId);
      const nextRefs = alreadyCited || existing.length >= 5 ? existing : [...existing, ref];
      const trimmed = current.text.trim();
      const nextText = !prefillText ? undefined
        : !trimmed ? prefillText
        : current.text.includes(prefillText) ? undefined
        : `${current.text.trimEnd()}\n\n${prefillText}`;
      session.edit({
        taskRefs: nextRefs,
        ...(nextText !== undefined ? { text: nextText } : {}),
      });
    }
    requestAnimationFrame(() => {
      thread.current?.querySelector<HTMLTextAreaElement>('.bot-composer textarea:not(:disabled)')?.focus();
    });
  }, [onCiteToBot, session]);
  useEffect(() => {
    const applyPrefill = (text: string) => {
      const current = session.getSnapshot().draft;
      const trimmed = current.text.trim();
      const nextText = !trimmed
        ? text
        : current.text.includes(text)
          ? current.text
          : `${current.text.trimEnd()}\n\n${text}`;
      session.edit({ text: nextText });
      requestAnimationFrame(() => {
        thread.current?.querySelector<HTMLTextAreaElement>('.bot-composer textarea:not(:disabled)')?.focus();
      });
    };
    const clearPendingIfMatch = (targetWorkspace: string) => {
      try {
        const raw = window.sessionStorage?.getItem('peer:pending-bot-composer-prefill');
        if (!raw) return null;
        const parsed = JSON.parse(raw) as { workspaceId?: string; text?: string };
        if (parsed?.workspaceId === targetWorkspace && typeof parsed.text === 'string' && parsed.text) {
          window.sessionStorage.removeItem('peer:pending-bot-composer-prefill');
          return parsed.text;
        }
      } catch {
        // Ignore storage read failures in restricted contexts.
      }
      return null;
    };
    const pendingText = clearPendingIfMatch(workspaceId);
    if (pendingText) applyPrefill(pendingText);
    const onPrefill = (event: Event) => {
      const detail = (event as CustomEvent<{ workspaceId?: string; text?: string }>).detail;
      if (detail?.workspaceId !== workspaceId || !detail.text) return;
      clearPendingIfMatch(workspaceId);
      applyPrefill(detail.text);
    };
    window.addEventListener('peer:prefill-bot-composer', onPrefill);
    return () => window.removeEventListener('peer:prefill-bot-composer', onPrefill);
  }, [workspaceId, session]);
  const context = useMemo(() => taskConversationContext(workspaceId, contextSessionId, conversation.messages, workIndex),
    [workspaceId, contextSessionId, conversation.messages, workIndex]);
  const publishedContext = useRef<string | undefined>(undefined);
  useEffect(() => {
    const key = JSON.stringify(context);
    if (publishedContext.current === key) return;
    publishedContext.current = key;
    onTaskContext?.(context);
  }, [context, onTaskContext]);
  useEffect(() => {
    if (!taskRequest) return;
    if (taskRequest.messageId) {
      setHighlightedId(taskRequest.messageId);
      setHighlightRequestId(value => value + 1);
    }
  }, [taskRequest]);

  const recoveryNeeded = conversation.status === 'ready' && Boolean(conversation.runtimeRecovery || conversation.recoveryAttention);
  const [recoveryShown, setRecoveryShown] = useState(recoveryNeeded);
  // Facts open the entry; it stays mounted while its exit closes the footprint.
  if (recoveryNeeded && !recoveryShown) setRecoveryShown(true);

  const detailsRow = useMemo(() => replyDetailsRow(replyDetailsId, conversation.rows, conversation.messages),
    [replyDetailsId, conversation.rows, conversation.messages]);
  const details = useReplyDetailsRow(workspaceId, replyDetailsId, detailsRow, activeConversationId);
  const detailsKey = detailsRow?.type === 'activity' ? detailsRow.activity.turnId
    : detailsRow?.type === 'message' ? detailsRow.message.turnId ?? detailsRow.message.id : replyDetailsId ?? '';
  const relatedReply = conversation.viewRows.find(row => row.type === 'reply' && replyRowContains(row, replyDetailsId));
  const replyThreads = useMemo(
    () => indexBotReplyThreads(conversation.messages, conversation.viewRows),
    [conversation.messages, conversation.viewRows],
  );
  const activeReplyThread = replyThreadId ? replyThreadForMessage(replyThreads, replyThreadId) : undefined;
  const activeReplyThreadOrigin = replyThreadId
    ? (activeReplyThread?.targetMessage ?? resolveReplyThreadOrigin(replyThreads, replyThreadId))
    : undefined;
  const activeReplyThreadRow = useMemo(
    () => (replyThreadId ? conversation.viewRows.find(row => replyRowContains(row, replyThreadId)) : undefined),
    [conversation.viewRows, replyThreadId],
  );
  const activeReplyThreadCount = replyThreadId ? (activeReplyThread?.count ?? 0) : undefined;
  useEffect(() => {
    onReplyThreadCount?.(activeReplyThreadCount);
  }, [onReplyThreadCount, activeReplyThreadCount]);
  const loadedDetail = details.row;
  const previousSlice = previousReplyTurnId(loadedDetail);
  const seedIds = relatedReply?.type === 'reply' ? [...relatedReplyDetailIds(relatedReply, detailsKey)] : [];
  if (previousSlice && previousSlice !== detailsKey && !seedIds.includes(previousSlice)) seedIds.push(previousSlice);
  const replyChain = useContinuousReplyTrace({
    workspaceId, conversationId: activeConversationId, currentId: replyDetailsId, current: loadedDetail, seedIds,
  });
  const [detailsOpen, setDetailsOpen] = useState<Record<string, Record<string, boolean>>>({});
  const detailsDisclosure = { open: detailsOpen[detailsKey] ?? { main: true }, toggle: (key: string, value: boolean) => {
    setDetailsOpen(current => current[detailsKey]?.[key] === value ? current : {
      ...Object.fromEntries(Object.entries(current).slice(-31)),
      [detailsKey]: { main: true, ...current[detailsKey], [key]: value },
    });
  } };
  const onInspectRef = useRef(onInspect);
  onInspectRef.current = onInspect;
  const replyDetailsIdRef = useRef(replyDetailsId);
  replyDetailsIdRef.current = replyDetailsId;
  const detailsKeyRef = useRef(detailsKey);
  detailsKeyRef.current = detailsKey;
  const hasInspect = Boolean(onInspect);
  const openEvidence = useCallback((evidenceRef: string, sourceTurn?: string) => onInspectRef.current?.({
    replyId: replyDetailsIdRef.current ?? undefined,
    fromReplyId: replyDetailsIdRef.current ?? undefined,
    evidence: { ok: false, evidenceRef, turnId: sourceTurn || detailsKeyRef.current || undefined, kind: 'observation', summary: '', truncated: false, code: '' },
    rounds: null,
  }), []);

  const obligations = useObligationGrants(workspaceId, profile.agentConversationId, onRefreshWork);
  const thread = useRef<HTMLDivElement>(null);
  const directCards = useDirectToolApprovalCards(workspaceId, viewing ? visibleConversationId ?? null : null);
  const [startingConversation, setStartingConversation] = useState(false);
  const [newConversationError, setNewConversationError] = useState<'busy' | 'failed' | null>(null);
  const latestPublic = conversation.messages.filter(message => message.kind !== 'agent_turn').at(-1);
  const canStartConversation = conversation.status === 'ready' && !startingConversation
    && !conversation.generating && !conversation.stopping
    && !conversation.inputDelivery.pendingInputs?.length
    && !directCards.some(card => card.resolvedState !== 'resolved')
    && Boolean(latestPublic && latestPublic.kind !== BOT_CONTEXT_BOUNDARY_KIND);
  const focusedNewThread = useRef(false);
  useEffect(() => {
    if (!focusOnThreadOpen || focusedNewThread.current || conversation.status !== 'ready' || !viewing) return;
    const textarea = thread.current?.querySelector<HTMLTextAreaElement>('.bot-composer textarea:not(:disabled)');
    if (textarea) {
      focusedNewThread.current = true;
      textarea.focus({ preventScroll: true });
    }
  }, [conversation.status, conversation.threadRuntime, focusOnThreadOpen, viewing]);

  const startConversation = async () => {
    setStartingConversation(true);
    setNewConversationError(null);
    try {
      const result = await clientApi.projectAgentNewConversation({ workspaceId });
      if (!result.ok) {
        setNewConversationError(result.code === 'BOT_TURN_IN_FLIGHT' ? 'busy' : 'failed');
        return;
      }
      if (conversation.detached) conversation.resumeLatest();
      else if (result.boundaryId) void conversation.reload();
      thread.current?.querySelector<HTMLTextAreaElement>('.bot-composer textarea:not(:disabled)')?.focus({ preventScroll: true });
    } catch {
      setNewConversationError('failed');
    } finally {
      setStartingConversation(false);
    }
  };
  const { bindings } = useDesktopShortcuts();
  useDesktopShortcutHandler(action => {
    if (action !== 'newConversation' || interactionLayers.modal() || thread.current?.closest('[inert], [hidden]')) return;
    if (global && canStartConversation) void startConversation();
    else thread.current?.querySelector<HTMLTextAreaElement>('.bot-composer textarea:not(:disabled)')?.focus({ preventScroll: true });
    return true;
  }, viewing && !taskWorkspace && !matterPane);
  const creationCards = useMemo(
    () => directCards.filter(card => isProjectCreationCapability(card.refs?.capabilityId)),
    [directCards],
  );
  const visibleTurns = new Set(conversation.viewRows.flatMap(row => row.type === 'reply'
    ? [row.activity?.turnId, ...row.messages.map(message => message.turnId)] : []));
  const lastCreationTurn = creationCards.at(-1)?.refs?.turnId;
  const tailCards = global ? directCards.filter(card => !isProjectCreationCapability(card.refs?.capabilityId)
    || !visibleTurns.has(card.refs?.turnId) && (card.resolvedState !== 'resolved' || card.refs?.turnId === lastCreationTurn)) : undefined;
  const globalConciergeValue = useMemo(
    () => (global ? { cards: creationCards, onOpenBot: onOpenProjectBot, onOpenEvidence: openEvidence } : null),
    [global, creationCards, onOpenProjectBot, openEvidence],
  );
  return (
    <CanvasWorkspaceContext.Provider value={workspaceId}>
    <BrowserEvidenceContext.Provider value={hasInspect ? openEvidence : null}>
    <BotInputContext.Provider value={conversation.answer}>
    <GlobalConciergeContext.Provider value={globalConciergeValue}>
    {projectMaterialsTarget && createPortal(<BotProjectMaterials workspaceId={workspaceId} index={workIndex}
      rows={conversation.rows} messages={conversation.messages} i18n={i18n} onOpenTask={onLocateSession} />, projectMaterialsTarget)}
    <ProjectionContext.Provider value={projection}>
    <BotWorkPanel suppressed={suppressWorkPanel} covered={coverWorkPanel} onRevealWorkPanel={onRevealWorkPanel} onCloseMatterPane={onCloseMatterPane} matterDetail={matterDetail} matterDetailFull={matterDetailFull} viewing={viewing} workspaceId={workspaceId} global={global} workIndex={workIndex} messages={conversation.messages}
      headerTarget={workPanelTarget} i18n={i18n}
      selectedMatterId={selectedMatterId} onOpenMatter={onOpenMatter} selectedSessionId={contextSessionId}
      conversationRequestId={taskRequest?.id}
      obligationGrants={obligations.grants} onOpenDocuments={onOpenDocuments} onOpenAutomations={onOpenAutomations}
      widePreference={wideWorkPanelPreference} onWidePreference={onWideWorkPanelPreference} onDismissWorkFocus={onDismissWorkFocus}
      archiveTotal={historyTotal} focusRequest={focusRequest}
      onOpenBot={() => onTaskConversation({})} onOpenTask={onOpenWorkSession ?? onLocateSession} onRefreshWork={onRefreshWork}
      onOpenCard={({ messageId, cardId }) => onTaskConversation({ messageId, cardId })}
      onOpenBlocker={sessionId => {
        const context = taskConversationContext(workspaceId, sessionId, conversation.messages, workIndex);
        if (context?.messageId && context.question) onTaskConversation({ messageId: context.messageId, cardId: context.question.cardId });
        else (onOpenWorkSession ?? onLocateSession)(sessionId);
      }}
      onOpenGrant={grantId => {
        const grant = thread.current?.querySelector<HTMLElement>(`#${CSS.escape(`obligation-grant-${grantId}`)}`);
        grant?.scrollIntoView({ block: 'nearest' });
        grant?.focus({ preventScroll: true });
      }}>
    <div ref={thread} className="bot-convo" hidden={Boolean(taskWorkspace || matterPane)} style={{
      '--bot-message-accent': avatar.kind === 'generated' ? resolveCatTheme(avatar.color).accent : generateAvatar(workspaceId).color,
    } as CSSProperties}>
      {global && viewing && !taskWorkspace && !matterPane && newConversationTarget ? createPortal(
      <button type="button" className="bot-profile is-icon"
        title={`${i18n.t('globalBot.conversation.new')} (${displayShortcut(bindings.newConversation.accelerator)})`} aria-label={i18n.t('globalBot.conversation.new')}
        disabled={!canStartConversation} onClick={() => void startConversation()}>
        <PeerIcon name="plus" size={16} />
      </button>, newConversationTarget) : null}
      {replyDetailsId && replyDetailsTarget ? createPortal(<BotDocumentPreview workspaceId={workspaceId} i18n={i18n}
        fromDetail={{ workspaceId, kind: 'reply', replyId: replyDetailsId }}><ReplyDetails key={replyDetailsId} row={details.row}
        segments={replyChain.segments.map(segment => segment.row)} earlier={Boolean(replyChain.earlierTurnId)} onLoadEarlier={replyChain.loadEarlier}
        loading={details.loading && replyChain.segments.length === 0}
        workspaceId={workspaceId} botName={label} workspacePath={modelControls.path} workIndex={workIndex} i18n={i18n}
        disclosure={detailsDisclosure}
        onOpenWork={onLocateSession} /></BotDocumentPreview>, replyDetailsTarget) : null}
      {replyThreadId && replyThreadTarget ? createPortal(
        <BotDocumentPreview workspaceId={workspaceId} i18n={i18n}
          fromDetail={{ workspaceId, kind: 'reply_thread', replyThreadId }}>
          <ReplyThreadDrawer
            summary={activeReplyThread}
            originMessage={activeReplyThreadOrigin}
            botName={label}
            hasOlder={conversation.hasOlder}
            onLoadOlder={conversation.loadOlder}
            onJump={(messageId) => { setHighlightedId(messageId); setHighlightRequestId(value => value + 1); }}
            onSendQuotedReply={conversation.sendQuotedReply}
            readOnly={Boolean((projection && (!projection.snapshot || projection.blocked)) || conversation.threadRuntime?.handoffDestinationId)}
            i18n={i18n}
          />
        </BotDocumentPreview>,
        replyThreadTarget,
      ) : null}
      {!connectInline ? <BotInputDeliveryControl workspaceId={workspaceId} actionsReady={conversation.deliveryVerified} blocker={suppressExecutionFailureBanner(conversation.inputDelivery.deliveryBlocker, conversation.messages) ? null : conversation.inputDelivery.deliveryBlocker ?? null}
        i18n={i18n} reload={conversation.reload} openSettings={onOpenProviders} /> : null}
      {recoveryShown ? <BotRecoveryControl key={workspaceId} workspaceId={workspaceId} status={conversation.runtimeRecovery} settled={!recoveryNeeded}
        i18n={i18n} onRetry={conversation.reload} onClosed={() => setRecoveryShown(false)} /> : null}
      {conversation.status === 'ready' && (conversation.cardsError && !conversation.runtimeRecovery || conversation.refreshError || conversation.catchUpRequired || conversation.inputDelivery.pendingInputsErrorCode || conversation.inputDelivery.pendingInputsTruncated) ? <div className="bot-thread-feedback" role="status">
        <div>
          {conversation.catchUpRequired ? <p>{i18n.t('resources.catchUp')}</p> : null}
          {conversation.cardsError && !conversation.runtimeRecovery ? <p>{i18n.t('projectAgent.chat.cardsUnavailable')}</p> : null}
          {conversation.refreshError ? <p>{i18n.t('projectAgent.chat.refreshFailed')}</p> : null}
          {conversation.inputDelivery.pendingInputsErrorCode ? <p>{i18n.t('projectAgent.delivery.queueUnavailable')}</p> : null}
          {conversation.inputDelivery.pendingInputsTruncated ? <p>{i18n.t('projectAgent.delivery.truncated', {
            count: conversation.inputDelivery.pendingInputs?.length ?? 0,
            total: conversation.inputDelivery.pendingInputsTotal ?? 0,
          })}</p> : null}
        </div>
        <button type="button" onClick={conversation.reload}>{i18n.t(conversation.catchUpRequired ? 'resources.continueRead' : 'projectAgent.history.retry')}</button>
      </div> : null}
      {conversation.status === 'error' ? (
        <div className="bot-thread-failed" role="status">
          <p className="bot-thread-error">{i18n.t('projectAgent.chat.loadFailed')}</p>
          <button type="button" onClick={conversation.reload}>{i18n.t(conversation.catchUpRequired ? 'resources.continueRead' : 'projectAgent.history.retry')}</button>
        </div>
      ) : (
        <BotMessageList key={`thread:${workspaceId}`} ready={conversation.status === 'ready'} locateMessage={conversation.locateMessage}
          leading={!logicalConversationId && <ConversationHandoffLink origin={conversation.threadRuntime?.lockedRuntime?.handoffOrigin}
            destination={conversation.threadRuntime?.handoffDestinationId}
            zh={i18n.locale.startsWith('zh')} onOpen={onOpenThread} />}
          workspaceId={workspaceId}
          readingIdentity={conversation.readingIdentity}
          historyRevision={conversation.historyRevision}
          rememberReading={conversation.rememberReading}
          canRememberReading={conversation.canRememberReading}
          detached={conversation.detached}
          onFollowLatest={conversation.resumeLatest}
          actionsReady={conversation.actionsReady}
          workIndex={workIndex}
          avatar={avatar}
          label={label}
          avatarMood={avatarMood}
          executorKind={channel.executorKind}
          runtimeManifestId={channel.runtimeManifestId}
          receiptScope={conversation.receiptScope}
          rows={conversation.viewRows}
          followRequestId={conversation.followRequestId}
          onReload={conversation.reload}
          hasOlder={conversation.hasOlder}
          olderError={conversation.olderError}
          onLoadOlder={conversation.loadOlder}
          onLoadNewer={conversation.loadNewer}
          highlightedId={highlightedId}
          highlightRequestId={highlightRequestId}
          onOpenPage={onOpenPage}
          focusTaskRequest={taskRequest?.draft ? null : taskRequest}
          emptyContent={global && conversation.status === 'ready' && !conversation.hasOlder && onModelConnected ? (
            <GlobalBotModelConnection required={connectInline} i18n={i18n} onConnected={async () => {
              await onModelConnected();
              await modelControls.reload();
            }} />
          ) : undefined}
          trailing={viewing && !taskWorkspace && !matterPane && visibleConversationId ? <div className="bot-direct-approval-lane">
            <DirectToolApprovalCards workspaceId={workspaceId} workspacePath={modelControls.path} cards={tailCards} conversationId={visibleConversationId} i18n={i18n} />
          </div> : null}
          i18n={i18n}
          onJump={(messageId) => { setHighlightedId(messageId); setHighlightRequestId(value => value + 1); }}
          onQuote={(messageId, excerpt) => {
            const [sourceId, text] = quoteRefsFor(messageId, excerpt);
            if (sourceId && text) setQuote({ messageId: sourceId, text });
          }}
          onRetry={(inputId) => {
            void conversation.retry(inputId);
          }}
          onDiscard={(inputId) => conversation.discardPending(inputId)}
          onRestoreToDraft={async (inputId) => {
            const result = await conversation.restorePendingToDraft(inputId);
            if (result.ok) {
              thread.current?.querySelector<HTMLTextAreaElement>('.bot-composer textarea:not(:disabled)')?.focus();
            }
            return result;
          }}
          onLocateSession={onLocateSession}
          onCiteToBot={citeToBot}
          onOpenMatter={target => {
            if (target.focusDecision && coverWorkPanel) onRevealWorkPanel?.();
            onOpenMatter(target);
          }}
          onOpenMatterEvidence={openEvidence}
          expandedReplyId={expandedReplyId}
          replyThreads={replyThreads}
          expandedReplyThreadId={expandedReplyThreadId}
          onOpenReplyThread={onInspect ? (targetId) => {
            if (expandedReplyThreadId && (
              expandedReplyThreadId === targetId
              || activeReplyThread?.targetMessageId === targetId
              || (activeReplyThreadRow && replyRowContains(activeReplyThreadRow, targetId))
            )) {
              onCloseReplyThread?.();
              return;
            }
            onInspect({
              replyThreadId: targetId,
              evidence: null,
              rounds: null,
            });
          } : undefined}
          onOpenDetails={onInspect ? (replyId) => {
            if (!replyId.trim() || !replyDetailsRow(replyId, conversation.rows, conversation.messages)) return;
            if (expandedReplyId && (expandedReplyId === replyId || relatedReply && replyRowContains(relatedReply, replyId))) {
              onCloseReplyDetails?.();
              return;
            }
            onInspect({
              replyId,
              evidence: null,
              rounds: null,
            });
          } : undefined}
        />
      )}
      {newConversationError ? <p className="bot-thread-error" role="status">{i18n.t(newConversationError === 'busy' ? 'globalBot.conversation.busy' : 'globalBot.conversation.failed')}</p> : null}
      {conversation.stopError ? <p className="bot-thread-error" role="alert">{i18n.t('projectAgent.chat.stopFailed')}</p> : null}
      <ObligationGrantList grants={obligations.grants} error={obligations.error} writer={obligations.writer} submittingId={obligations.submittingId}
        i18n={i18n} onConfirm={obligations.confirm} onReject={obligations.reject} onRetry={obligations.retry} />
      {projection && <ProjectionBar open={onOpenMatter} locate={inputId => {
        const message = conversation.messages.find(m => m.inputId === inputId || m.id === inputId || m.id === `input-${inputId}`);
        if (message) { setHighlightedId(message.id); setHighlightRequestId(value => value + 1); }
        else { setHighlightedId(`input-${inputId}`); setHighlightRequestId(value => value + 1); }
      }}/>}
      <BotConversationComposer key={`composer:${workspaceId}`} workspaceId={workspaceId}
        conversation={conversation} profile={profile} waitingForModel={waitingForModel} modelControls={modelControls} label={label} i18n={i18n} taskRequest={taskRequest}
        citeRequest={citeRequest} onOpenTask={onLocateSession} onOpenRuntimes={onOpenRuntimes}
        onJump={messageId => { setHighlightedId(messageId); setHighlightRequestId(value => value + 1); }} />
    </div>
    {matterPane}
    {taskWorkspace}
    </BotWorkPanel>
    </ProjectionContext.Provider>
    </GlobalConciergeContext.Provider>
    </BotInputContext.Provider>
    </BrowserEvidenceContext.Provider>
    </CanvasWorkspaceContext.Provider>
  );
}
