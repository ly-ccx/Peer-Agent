import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { TranslationKey } from '@peer-agent/i18n';
import { updateQuietFeed } from './quietFeedGrouping';
import type { QuietFeedPage } from '@peer-agent/protocol';
import { clientApi } from '../../clientApi';
import { useInputRecoverySession, useInputRecoveryState } from './useInputRecovery';
import { conversationInputKeys } from './inputRecoveryProjection';
import { projectBotRecoveryStatus, projectInputWasReceived, type ProjectAgentSubmitInputResult } from '@peer-agent/protocol';
import type { BotInputDeliveryRead, DirectConversationRuntime, ProjectAgentActivity, RuntimeBinding } from '@peer-agent/protocol';
import { attachBotProcesses, isActivityRunning, mergeBotActivity, visibleBotActivity, activityFromConversationSnapshot } from './botActivityState';
import { recoveryConversationRows } from './recoveryConversationRows.ts';
import { awaitingInputAnswered, continuousReplyRows, type AwaitingBotInput } from './botReplyContinuity';
import { questionForInput, hideAcknowledgedQuestions } from './botQuestionState';
import { createConversationRefresh } from './conversationRefresh.ts';
import { ConversationCatchUpRequired, conversationDisplaySnapshot, createConversationPager } from './conversationPager.ts';
import { ConversationTransientError, createTransientRefresh, transientAvailability, transientPendingAvailability } from './conversationTransient.ts';
import { conversationValuesEqual } from './conversationValueEquality';
import { createBrowserFrameScheduler, createLeadingFrameBatch } from '../../chat/state/frameCoalescer.ts';
import { mergeConversationCards, statusAfterRefreshFailure } from './conversationSections.ts';
import { boundedConversationWindow, botSwitchViewCache, isBotDisplayInvalidation } from './botSwitchViewCache';
import { conversationReadingMemory } from './conversationReadingMemory';
import { useBotSwitchSlot } from './useBotSwitchView';
import {
  applyOptimistic,
  mergePendingInputs,
  projectConversationRows,
  type BotChatMessage,
  type ConversationDisplayRow,
  type PendingBotInput,
} from './botConversationState';

interface FamiliarizeOffer {
  readonly text: string;
  readonly action: string;
}

export type BotConversationStatus = 'loading' | 'ready' | 'error';

export type SetConversationRuntimeResult =
  | { readonly ok: true }
  | { readonly ok: false; readonly code: string };

/** Only accept activity belonging to this workspace and this exact thread conversation ID. */
export function shouldAcceptBotActivity(
  event: { readonly workspaceId: string; readonly conversationId?: string },
  workspaceId: string,
  effectiveConversationId?: string,
): boolean {
  if (event.workspaceId !== workspaceId) return false;
  if (!effectiveConversationId || !event.conversationId) return false;
  return event.conversationId === effectiveConversationId;
}

/** Synchronously project a runtime switch onto threadRuntime so clearing draft.runtimeOverride on send never flickers. */
export function applyOptimisticThreadRuntime(
  previous: DirectConversationRuntime | undefined,
  binding: RuntimeBinding,
  conversationId?: string,
): DirectConversationRuntime {
  const prevLock = previous?.lockedRuntime;
  const manifestId = binding.kind === 'acp'
    ? (binding.acpProductId ?? (prevLock?.kind === 'acp' ? prevLock.manifestId : ''))
    : binding.kind;
  const hasLock = previous?.runtimeState === 'locked' || Boolean(prevLock);
  const nextLock = hasLock
    ? {
      ...(prevLock ?? {
        accountScopeFingerprint: '',
        lockedAt: new Date().toISOString(),
      }),
      kind: binding.kind,
      instanceId: binding.instanceId ?? prevLock?.instanceId ?? '',
      manifestId,
    }
    : undefined;
  return {
    ...previous,
    conversationId: previous?.conversationId ?? conversationId,
    runtimeState: hasLock ? 'locked' : (previous?.runtimeState ?? 'empty'),
    ...(nextLock ? { lockedRuntime: nextLock } : {}),
    runtimeCandidate: binding,
  };
}

function readFamiliarizeOffer(value: unknown): FamiliarizeOffer | null {
  if (!value || typeof value !== 'object') return null;
  const record = value as { text?: unknown; action?: unknown };
  const text = typeof record.text === 'string' ? record.text.trim() : '';
  if (!text) return null;
  const action = typeof record.action === 'string' && record.action.trim() ? record.action.trim() : '先熟悉一下';
  return { text, action };
}

function familiarizeMessage(offer: FamiliarizeOffer, createdAt: string): BotChatMessage {
  return {
    id: 'familiarize-offer',
    kind: 'system_card',
    role: 'assistant',
    content: offer.text,
    createdAt,
    replyTo: [],
    sources: [],
    marks: [],
    dispositions: [],
    rounds: [],
    meta: {},
    proactive: false,
    cards: [{
      cardId: 'familiarize-offer',
      kind: 'familiarize',
      content: offer.text,
      actions: [{
        id: 'familiarize',
        channel: 'project-agent:start-familiarize',
        payload: { text: offer.action },
      }],
    }],
    quoteRefs: [],
    separatorLabel: '',
  };
}

export function useBotConversation(
  workspaceId: string,
  viewing = true,
  global = false,
  conversationId?: string,
  mainConversationId?: string,
  activeDirectId?: string,
) {
  const isActiveMainChat = !conversationId || conversationId === mainConversationId || conversationId === activeDirectId;
  const slot = useBotSwitchSlot(workspaceId);
  const generation = slot?.generation();
  const viewingRef = useRef(viewing);
  viewingRef.current = viewing;
  const [warm] = useState(() => ({
    timeline: slot?.read('timeline')?.value,
    cards: slot?.read('cards')?.value,
    activity: slot?.read('activity')?.value,
    delivery: slot?.read('delivery')?.value,
    threadRuntime: slot?.read('threadRuntime')?.value,
  }));
  const initial = warm.timeline?.anchor ?? warm.timeline?.latest;
  const initialMessages = () => warm.timeline?.anchor && warm.timeline.joinLatest
    ? [...warm.timeline.anchor.messages, ...warm.timeline.latest.messages] : initial?.messages ?? [];
  const [messages, setMessages] = useState<readonly BotChatMessage[]>(initialMessages);
  const [familiarizeOffer, setFamiliarizeOffer] = useState<FamiliarizeOffer | null>(() => readFamiliarizeOffer(warm.timeline?.latest.familiarizeOffer));
  const session = useInputRecoverySession(workspaceId, 'desktop', conversationId);
  const [threadRuntime, setThreadRuntime] = useState<DirectConversationRuntime | undefined>(warm.threadRuntime);
  const threadRuntimeRef = useRef<DirectConversationRuntime | undefined>(threadRuntime);
  threadRuntimeRef.current = threadRuntime;
  const effectiveConversationId = conversationId ?? threadRuntime?.conversationId ?? mainConversationId ?? slot?.conversationId;
  const effectiveConversationIdRef = useRef<string | undefined>(effectiveConversationId);
  effectiveConversationIdRef.current = effectiveConversationId;
  const runtimeCommitSeqRef = useRef(0);
  const pendingRuntimeSwitchRef = useRef(false);
  useLayoutEffect(() => {
    if (!viewing && session.hasUnsavedChanges()) void session.flush();
  }, [session, viewing]);
  const recovery = { session, state: useInputRecoveryState(session, conversationInputKeys) };
  const [inputDelivery, setInputDelivery] = useState<BotInputDeliveryRead>(() => warm.delivery ?? {});
  const localPending = useMemo<readonly PendingBotInput[]>(() => [
    ...recovery.state.pending.map(item => {
      const rejectionCode = recovery.state.rejected[item.inputId];
      const state = recovery.state.sending.includes(item.inputId)
        ? 'sending' as const
        : rejectionCode ? 'rejected' as const : 'unknown' as const;
      return {
        ...item,
        state,
        ...(rejectionCode ? { rejectionCode } : {}),
        ...(recovery.state.mutating.includes(item.inputId) ? { busy: true } : {}),
      };
    }),
    ...recovery.state.received.map(item => ({ ...item, state: 'received' as const })),
  ], [recovery.state.pending, recovery.state.received, recovery.state.sending, recovery.state.rejected, recovery.state.mutating]);
  const pending = useMemo(() => mergePendingInputs(inputDelivery.pendingInputs ?? [], localPending,
    conversationId ? { kind: 'direct', conversationId } : undefined),
    [inputDelivery.pendingInputs, localPending, conversationId]);
  const [restoredNotice, setRestoredNotice] = useState<TranslationKey | null>(null);
  const [status, setStatus] = useState<BotConversationStatus>(initial ? 'ready' : 'loading');
  const [cards, setCards] = useState<readonly Record<string, unknown>[]>(() => warm.cards ?? []);
  const [cardsError, setCardsError] = useState(false);
  const [recoveryAttention, setRecoveryAttention] = useState(false);
  const [runtimeRecovery, setRuntimeRecovery] = useState<import('@peer-agent/protocol').BotRecoveryStatus | null>(null);
  const [refreshError, setRefreshError] = useState(false);
  const [catchUpRequired, setCatchUpRequired] = useState(false);
  const [awaitingInputs, setAwaitingInputs] = useState<readonly AwaitingBotInput[]>([]);
  const [hasOlder, setHasOlder] = useState(Boolean(initial?.nextCursor));
  const [historyRevision, setHistoryRevision] = useState(0);
  const [detached, setDetached] = useState(Boolean(warm.timeline?.anchor && !warm.timeline.joinLatest));
  const [verified, setVerified] = useState(false);
  const [cardsVerified, setCardsVerified] = useState(false);
  const [olderError, setOlderError] = useState(false);
  const [activity, setActivity] = useState<ProjectAgentActivity | null>(() => warm.activity ?? null);
  const [stopping, setStopping] = useState(false);
  const [stopError, setStopError] = useState(false);
  const followRequestId = 0;
  const quietEnabled = isActiveMainChat && !detached;
  const [quiet, setQuiet] = useState<{ identity: string; page: QuietFeedPage }>();
  const pagerRef = useRef<ReturnType<typeof createConversationPager> | null>(null);
  const generationRef = useRef(0);
  const activityEventRef = useRef(0);
  const replyIdentitiesRef = useRef(new Map<string, string>());
  const projectionRef = useRef<Parameters<typeof projectConversationRows>[1]>(null);
  const refreshRef = useRef<(() => void) | null>(null);
  const saveWindowRef = useRef<(anchorId?: string) => void>(() => {});
  const readingIdentity = slot?.readingIdentity() ?? workspaceId;
  const [reloadRevision, setReloadRevision] = useState(0);
  const receiptScope = useMemo(() => ({}), [readingIdentity, viewing, reloadRevision, messages.at(-1)?.id, pending.at(-1)?.inputId]);

  const dropEchoed = useCallback((next: readonly BotChatMessage[]) => {
    const userInputs = next.filter(message => message.kind === 'user_input');
    recovery.session.observeReceived(
      userInputs.flatMap(message =>
        message.inputId ? [message.inputId] : message.id.startsWith('input-') ? [message.id.slice(6)] : []),
      userInputs.flatMap(message =>
        message.answerTo ? [{ answerTo: message.answerTo, text: message.content }] : []),
    );
  }, [recovery.session]);

  useEffect(() => { if (verified && recovery.state.ready) dropEchoed(messages); }, [dropEchoed, messages, recovery.state.ready, verified]);

  useEffect(() => {
    const ticket = generationRef.current + 1;
    generationRef.current = ticket;
    const beginTimeline = () => slot?.begin('timeline');
    let timeline: ReturnType<typeof beginTimeline>;
    const active = () => generationRef.current === ticket && slot?.generation() === generation;
    let offeredWindow: ReturnType<ReturnType<typeof createConversationPager>['windowFor']>;
    let previousTip: string | undefined;
    let initializedRead = false;
    // Keep the pager and its reading position across detach/resume.
    let quietEnabled = isActiveMainChat && !(warm.timeline?.anchor && !warm.timeline.joinLatest);
    let syncSubscriptions = () => {};
    setQuiet(undefined);
    let feed: QuietFeedPage | undefined;
    let publishedFeed: QuietFeedPage | undefined;
    let latestFeed: QuietFeedPage | undefined;
    const pager = createConversationPager({
      seed: warm.timeline,
      onHistoryReplaced: () => { feed = latestFeed; if (!conversationId && slot?.generation() === generation) botSwitchViewCache.evict(workspaceId); },
      read: async params => {
        const revision = activityEventRef.current;
        const delivery = !params.before ? slot?.begin('delivery') : undefined;
        const result = await clientApi.projectAgentReadConversation({ workspaceId, conversationId, ...params, presentationOnly: true, view: 'interactions',
          ...(quietEnabled && { includeQuietFeed: true, ...(!params.before && feed?.feedVersion && { quietFeedVersion: feed.feedVersion }) }),
        });
        if (quietEnabled && active() && result.ok && !result.availability) {
          if (!params.before && result.quietFeedStatus === 'full') latestFeed = result.quietFeed;
          feed = updateQuietFeed(result.status === 'refresh' && result.quietFeed ? undefined : feed, result, Boolean(params.before));
        }
        const windowTransient = Boolean(transientAvailability(result));
        const queueTransient = !params.before && Boolean(transientPendingAvailability(result));
        if (windowTransient || queueTransient) openDelivery = delivery;
        else if (!result.ok) {
          openDelivery = undefined;
          delivery?.fail(result.code);
        } else if (delivery) {
          openDelivery = undefined;
          delivery.commit({
            deliveryBlocker: result.deliveryBlocker, pendingInputs: result.pendingInputs,
            pendingInputsTotal: result.pendingInputsTotal, pendingInputsTruncated: result.pendingInputsTruncated,
            pendingInputsErrorCode: result.pendingInputsErrorCode,
          });
        }
        // A cold view can be left while its first IPC is still in flight.
        // Prime only its own unfilled slot; a newer visit wins the ticket.
        if (result.ok && !result.availability && !params.before && !params.sourceVersion && !result.status && !active() && timeline?.current() && !slot?.read('timeline')?.value) {
          timeline.commit({ latest: conversationDisplaySnapshot(result) });
        }
        if (active() && !params.before) {
          if (result.threadRuntime && !pendingRuntimeSwitchRef.current) {
            const next = result.threadRuntime;
            if (!conversationId && next.conversationId) {
              effectiveConversationIdRef.current = next.conversationId;
            }
            slot?.begin('threadRuntime').commit(next);
            threadRuntimeRef.current = next;
            setThreadRuntime(previous => conversationValuesEqual(previous, next) ? previous : next);
          }
          setRuntimeRecovery(result.recovery ?? null);
          setRecoveryAttention(result.recoveryAttention === true);
          // A rebuilding queue keeps the receipts already on screen. The mapped
          // error code is not a failure until silent retries are exhausted.
          if (queueTransient) {
            heldQueueCode = result.pendingInputsErrorCode ?? transientPendingAvailability(result) ?? undefined;
            queueNeedsRetry = true;
          } else {
            heldQueueCode = undefined;
            queueNeedsRetry = false;
          }
          setInputDelivery(previous => {
            const next = {
              ...previous,
              ...('deliveryBlocker' in result ? { deliveryBlocker: result.deliveryBlocker } : {}),
              pendingInputsErrorCode: queueTransient
                ? previous.pendingInputsErrorCode
                : result.pendingInputsErrorCode ?? (!result.ok ? previous.pendingInputsErrorCode : undefined),
            };
            return conversationValuesEqual(previous, next) ? previous : next;
          });
        }
        // Carry the read fence to publication; never clear live state before its messages.
        return { ...result, activityRevision: revision };
      },
      publish: snapshot => {
        if (!active()) return;
        if (quietEnabled !== (isActiveMainChat && !snapshot.detached)) {
          quietEnabled = isActiveMainChat && !snapshot.detached;
          feed = latestFeed = undefined;
          syncSubscriptions();
          if (quietEnabled) queueMicrotask(() => { if (active()) refreshRef.current?.(); });
        }
        // Publish only once the pager has joined any intervening pages.
        if (publishedFeed !== feed) {
          publishedFeed = feed;
          setQuiet(feed ? { identity: readingIdentity, page: feed } : undefined);
        }
        setMessages(snapshot.messages);
        setDetached(snapshot.detached);
        if (snapshot.historyReplaced) setHistoryRevision(revision => revision + 1);
        const cachedWindow = slot?.read('timeline')?.value;
        if (snapshot.unchanged && cachedWindow) timeline?.commit(cachedWindow);
        else {
          const reading = conversationReadingMemory.read(readingIdentity);
          saveWindowRef.current(reading?.following ? undefined : reading?.anchor?.messageId);
        }
        if (snapshot.pendingInputs) setInputDelivery(previous => {
          const next = { ...previous, pendingInputs: snapshot.pendingInputs,
            pendingInputsTotal: snapshot.pendingInputsTotal, pendingInputsTruncated: snapshot.pendingInputsTruncated,
            pendingInputsErrorCode: undefined };
          return conversationValuesEqual(previous, next) ? previous : next;
        });
        setActivity(current => activityFromConversationSnapshot(current, snapshot.activity, workspaceId,
          snapshot.activityRevision, activityEventRef.current));
        if (!snapshot.unchanged) dropEchoed(snapshot.messages);
        setHasOlder(snapshot.hasOlder);
        if ('familiarizeOffer' in snapshot) setFamiliarizeOffer(readFamiliarizeOffer(snapshot.familiarizeOffer));
        setStatus('ready');
        setRefreshError(false);
      },
    });
    pagerRef.current = pager;
    saveWindowRef.current = anchorId => {
      if (slot?.generation() !== generation || !timeline?.current()) return;
      const window = pager.windowFor(anchorId);
      if (!window || offeredWindow === window) return;
      offeredWindow = window;
      timeline.commit(boundedConversationWindow(window) ?? window);
    };
    const cardRefresh = createConversationRefresh(async () => {
      const cardTicket = slot?.begin('cards');
      try {
        const result = await clientApi.projectAgentReadConversation({
          workspaceId,
          ...(conversationId ? { conversationId } : {}),
          view: 'cards',
        });
        if (result.ok) cardTicket?.commit(result.cards ?? []);
        else cardTicket?.fail(result.code);
        if (!active()) return;
        setRecoveryAttention(result.recoveryAttention === true);
        setRuntimeRecovery(result.recovery ?? (!result.ok && result.code?.startsWith('coordination_') ? projectBotRecoveryStatus(result.code) : null));
        if (!result.ok) { setCardsVerified(false); setCardsError(true); return; }
        const next = result.cards ?? [];
        setCards(previous => conversationValuesEqual(previous, next) ? previous : next);
        setCardsVerified(true); setCardsError(false);
      } catch {
        cardTicket?.fail();
        if (active()) { setCardsVerified(false); setCardsError(true); }
      }
    }, { delayMs: 80 });
    let queueNeedsRetry = false;
    let heldQueueCode: string | undefined;
    let openDelivery: { fail: (code?: string) => void } | undefined;
    let refreshNow = () => {};
    const transient = createTransientRefresh({
      schedule: (ms, run) => {
        const timer = setTimeout(run, ms);
        return () => clearTimeout(timer);
      },
      onExhausted: (kind) => {
        if (!active()) return;
        if (kind === 'messages') {
          setRefreshError(true);
          setStatus(statusAfterRefreshFailure);
        }
        if (heldQueueCode) {
          const code = heldQueueCode;
          setInputDelivery(previous => {
            const next = { ...previous, pendingInputsErrorCode: code };
            return conversationValuesEqual(previous, next) ? previous : next;
          });
        }
      },
      onRetry: () => refreshNow(),
    });
    let pausedCatchUp = false;
    const refresh = createConversationRefresh(async () => {
      if (pausedCatchUp) return;
      timeline = beginTimeline();
      const activityTicket = slot?.begin('activity');
      offeredWindow = undefined;
      try {
        await pager.refresh();
        if (!active()) return;
        setVerified(true);
        setCatchUpRequired(false);
        const tip = pager.latestMessageId();
        if (!conversationId && viewingRef.current && initializedRead && tip && tip !== previousTip) {
          void clientApi.projectAgentMarkRead({ workspaceId }).catch(() => {});
        }
        previousTip = tip;
        initializedRead = true;
        activityTicket?.commit(pager.latestActivity());
        if (queueNeedsRetry) {
          if (transient.note('queue')) openDelivery?.fail(heldQueueCode);
        } else {
          transient.reset();
          heldQueueCode = undefined;
          openDelivery = undefined;
        }
      } catch (error) {
        if (error instanceof ConversationTransientError) {
          const exhausted = active() && transient.note('messages');
          if (exhausted) {
            timeline?.fail(error.code);
            activityTicket?.fail();
            openDelivery?.fail(error.code);
          }
          if (active()) void cardRefresh.request();
          return;
        }
        const code = error instanceof Error ? error.message : undefined;
        timeline?.fail(code);
        activityTicket?.fail();
        if (!active()) return;
        pausedCatchUp = error instanceof ConversationCatchUpRequired;
        setCatchUpRequired(pausedCatchUp); setRefreshError(!pausedCatchUp);
        setStatus(isBotDisplayInvalidation(code) ? 'error' : statusAfterRefreshFailure);
      }
      if (active()) void cardRefresh.request();
    }, { delayMs: isActiveMainChat ? 150 : 80 });
    refreshNow = () => { void refresh.start(); };
    const onChange = (event: { workspaceIds?: readonly string[] }) => {
      const ids = event?.workspaceIds ?? [];
      if (ids.length > 0 && !ids.includes(workspaceId)) return;
      transient.reset();
      if (pausedCatchUp) void cardRefresh.request(); else void refresh.request();
    };
    refreshRef.current = () => {
      pausedCatchUp = false;
      transient.reset();
      queueNeedsRetry = false;
      heldQueueCode = undefined;
      void refresh.start();
    };
    let offBus: (() => void) | undefined;
    let offMatter: (() => void) | undefined;
    syncSubscriptions = () => {
      offBus?.();
      offMatter?.();
      offBus = quietEnabled ? clientApi.botBus?.onChange(() => onChange({})) : undefined;
      offMatter = quietEnabled ? clientApi.onProjectMatterChanged?.(event => onChange({ workspaceIds: [event.workspaceId] })) : undefined;
    };
    syncSubscriptions();
    const offMessages = clientApi.onProjectAgentConversationChanged(onChange);
    const offFacts = clientApi.onProjectAgentChanged(onChange);
    const immediateActivity = new Set(['awaiting_permission', 'settling', 'done', 'error', 'stopped', 'disposed']);
    const activityBatch = createLeadingFrameBatch<ProjectAgentActivity>({
      scheduler: createBrowserFrameScheduler(),
      now: () => (typeof performance !== 'undefined' ? performance.now() : Date.now()),
      isImmediate: (event) => immediateActivity.has(event.phase),
      commit: (event) => {
        if (!active()) return;
        // Commit into the retained switch-view cache once per animation frame
        // instead of synchronously JSON.stringify + TextEncoder on every raw token.
        slot?.begin('activity').commit(event);
        setActivity(current => mergeBotActivity(current, event, workspaceId));
      },
    });
    const offActivity = clientApi.onProjectAgentActivity(event => {
      if (!active() || !shouldAcceptBotActivity(event, workspaceId, effectiveConversationIdRef.current)) return;
      activityEventRef.current += 1;
      activityBatch.push(event);
      if (['awaiting_permission', 'done', 'error', 'stopped', 'disposed'].includes(event.phase)) onChange({ workspaceIds: [workspaceId] });
    });
    void refresh.start();
    return () => {
      activityBatch.cancel();
      refresh.stop();
      cardRefresh.stop();
      transient.stop();
      pager.stop();
      if (pagerRef.current === pager) pagerRef.current = null;
      refreshRef.current = null;
      saveWindowRef.current = () => {};
      generationRef.current += 1;
      offBus?.();
      offMatter?.();
      offMessages?.();
      offFacts?.();
      offActivity?.();
    };
  }, [dropEchoed, workspaceId, conversationId, slot, generation, readingIdentity, warm.timeline, isActiveMainChat, activeDirectId]);

  const loadNewer = useCallback(async () => {
    const pager = pagerRef.current;
    try { await pager?.newer(); }
    catch { if (pagerRef.current === pager) setRefreshError(true); }
  }, []);
  const loadOlder = useCallback(async () => {
    const pager = pagerRef.current;
    setOlderError(false);
    try { await pager?.older(); }
    catch { if (pagerRef.current === pager) setOlderError(true); }
  }, []);
  const locateMessage = useCallback(async (id: string, maxPages?: number, isActive?: () => boolean) => {
    const pager = pagerRef.current;
    try { return await pager?.locate(id, maxPages, isActive) ?? false; }
    catch { if (pagerRef.current === pager) setOlderError(true); return false; }
  }, []);

  useEffect(() => {
    setAwaitingInputs(current => current.some(input => awaitingInputAnswered(messages, input.inputId))
      ? current.filter(input => !awaitingInputAnswered(messages, input.inputId)) : current);
  }, [messages]);

  const decorated = useMemo(() => mergeConversationCards(messages, cards), [messages, cards]);
  const received = useCallback((result: ProjectAgentSubmitInputResult, ticket: number) => {
    const input = result.input;
    if (generationRef.current === ticket && input && projectInputWasReceived(result, workspaceId, input.inputId)) {
      if (input.lockedRuntime) {
        const locked = input.lockedRuntime;
        setThreadRuntime(previous => ({
          ...previous, conversationId: previous?.conversationId ?? conversationId,
          runtimeState: 'locked', lockedRuntime: locked,
          ...(input.runtimeOverride ? { runtimeCandidate: input.runtimeOverride } : {}),
        }));
      }
      setAwaitingInputs(current => [...current.filter(item => item.inputId !== input.inputId), {
        inputId: input.inputId, ...(!result.ok ? { deliveryIssue: true } : {}),
      }]);
    }
    return result;
  }, [conversationId, workspaceId]);
  const setConversationRuntime = useCallback(async (runtimeBinding: RuntimeBinding): Promise<SetConversationRuntimeResult> => {
    const ticket = generationRef.current;
    const seq = runtimeCommitSeqRef.current + 1;
    runtimeCommitSeqRef.current = seq;
    const previous = threadRuntimeRef.current;
    const optimistic = applyOptimisticThreadRuntime(previous, runtimeBinding, conversationId ?? effectiveConversationIdRef.current);
    pendingRuntimeSwitchRef.current = true;
    threadRuntimeRef.current = optimistic;
    slot?.begin('threadRuntime').commit(optimistic);
    setThreadRuntime(current => conversationValuesEqual(current, optimistic) ? current : optimistic);
    try {
      const result = await clientApi.projectAgentSetConversationRuntime({
        workspaceId,
        ...(conversationId ? { conversationId } : {}),
        runtimeBinding,
      });
      if (generationRef.current !== ticket || runtimeCommitSeqRef.current !== seq) {
        return result?.ok ? { ok: true } : { ok: false, code: result?.code || 'RUNTIME_BINDING_REJECTED' };
      }
      pendingRuntimeSwitchRef.current = false;
      if (result?.ok) {
        if (result.threadRuntime) {
          const next = result.threadRuntime;
          slot?.begin('threadRuntime').commit(next);
          threadRuntimeRef.current = next;
          setThreadRuntime(current => conversationValuesEqual(current, next) ? current : next);
        }
        return { ok: true };
      }
      if (previous) slot?.begin('threadRuntime').commit(previous);
      threadRuntimeRef.current = previous;
      setThreadRuntime(previous);
      return { ok: false, code: result?.code || 'RUNTIME_BINDING_REJECTED' };
    } catch (error) {
      const code = (error && typeof error === 'object' && 'code' in error && typeof (error as { code?: unknown }).code === 'string')
        ? (error as { code: string }).code
        : 'peer_core_not_ready';
      if (generationRef.current === ticket && runtimeCommitSeqRef.current === seq) {
        pendingRuntimeSwitchRef.current = false;
        if (previous) slot?.begin('threadRuntime').commit(previous);
        threadRuntimeRef.current = previous;
        setThreadRuntime(previous);
      }
      return { ok: false, code };
    }
  }, [workspaceId, conversationId, slot]);
  const clearRestoredNotice = useCallback(() => setRestoredNotice(null), []);
  const send = useCallback(async (_text?: string, quoteRefs: readonly string[] = []) => {
    const ticket = generationRef.current;
    setRestoredNotice(null);
    const pendingOverride = recovery.session.getSnapshot().draft.runtimeOverride;
    if (pendingOverride) {
      const optimistic = applyOptimisticThreadRuntime(threadRuntimeRef.current, pendingOverride, conversationId ?? effectiveConversationIdRef.current);
      threadRuntimeRef.current = optimistic;
      slot?.begin('threadRuntime').commit(optimistic);
      setThreadRuntime(current => conversationValuesEqual(current, optimistic) ? current : optimistic);
    }
    const answerTo = questionForInput(applyOptimistic(decorated, pending), quoteRefs);
    const result = await recovery.session.send({ quoteRefs, answerTo });
    if (generationRef.current === ticket && result.code === 'QUESTION_CLOSED') {
      const draft = recovery.session.getSnapshot().draft;
      if (draft.text || draft.quote || draft.attachments.length || draft.taskRefs?.length || draft.resourceFeedback?.length || draft.runtimeOverride) {
        setRestoredNotice('projectAgent.chat.restoredClosedQuestionNotice');
      }
    }
    return received(result, ticket);
  }, [recovery.session, decorated, pending, received, conversationId, slot]);
  const answer = useCallback(async (text: string, answerTo?: string) => {
    const ticket = generationRef.current;
    return received(await recovery.session.send({ text, answerTo, useDraft: false }), ticket);
  }, [recovery.session, received]);
  const sendQuotedReply = useCallback(async (text: string, quoteRefs: readonly string[]) => {
    const ticket = generationRef.current;
    const answerTo = questionForInput(applyOptimistic(decorated, pending), quoteRefs);
    return received(await recovery.session.send({ text, quoteRefs, answerTo, useDraft: false }), ticket);
  }, [recovery.session, decorated, pending, received]);
  const retry = useCallback(async (inputId: string) => {
    const ticket = generationRef.current;
    return received(await recovery.session.retry(inputId), ticket);
  }, [recovery.session, received]);
  const discardPending = useCallback(async (inputId: string) => (
    recovery.session.discard(inputId)
  ), [recovery.session]);
  const restorePendingToDraft = useCallback(async (inputId: string) => {
    const ticket = generationRef.current;
    const wasRejected = Boolean(recovery.session.getSnapshot().rejected[inputId]);
    const result = await recovery.session.restoreToDraft(inputId);
    if (result.ok && generationRef.current === ticket) {
      setRestoredNotice(wasRejected ? null : 'projectAgent.chat.restoredUnconfirmedNotice');
    }
    return result;
  }, [recovery.session]);

  useEffect(() => { if (!isActivityRunning(activity)) setStopping(false); }, [activity]);

  const handedOff = Boolean(threadRuntime?.lockedRuntime?.handoffOrigin);
  const offered = useMemo(() => !global && !handedOff && familiarizeOffer && pending.length === 0 && !decorated.some(message => ['user_input', 'agent_reply'].includes(message.kind))
    ? [...decorated, familiarizeMessage(familiarizeOffer, decorated[decorated.length - 1]?.createdAt || '')]
    : decorated, [global, handedOff, familiarizeOffer, decorated, pending.length]);
  const shown = useMemo(() => hideAcknowledgedQuestions(applyOptimistic(offered, pending)), [offered, pending]);
  const historyRows = useMemo(() => {
    const projected = projectConversationRows(shown, projectionRef.current);
    projectionRef.current = projected;
    return projected.rows;
  }, [shown]);
  const rows: ConversationDisplayRow[] = useMemo(() => {
    const next: ConversationDisplayRow[] = attachBotProcesses(historyRows, shown, activity);
    const current = visibleBotActivity(activity, shown);
    if (current) next.push({ type: 'activity', activity: current });
    return next;
  }, [historyRows, shown, activity]);
  const viewRows = useMemo(() => continuousReplyRows(rows, shown, awaitingInputs, pending, replyIdentitiesRef.current,
    stopping ? activity?.turnId : undefined), [rows, shown, awaitingInputs, pending, stopping, activity?.turnId]);
  const stop = async () => {
    if (!verified || !isActivityRunning(activity) || !activity || stopping) return;
    const ticket = generationRef.current;
    setStopping(true); setStopError(false);
    let accepted = false;
    try {
      const result = await clientApi.projectAgentStopResponse({ workspaceId, turnId: activity.turnId });
      accepted = result.ok;
      if (generationRef.current === ticket && !result.ok && result.code !== 'STALE_TURN') setStopError(true);
    } catch { if (generationRef.current === ticket) setStopError(true); }
    finally { if (generationRef.current === ticket && !accepted) setStopping(false); }
  };

  return {
    status,
    threadRuntime,
    setConversationRuntime,
    actionsReady: cardsVerified && verified,
    deliveryVerified: verified,
    readingIdentity, historyRevision,
    rememberReading: (anchorId?: string) => saveWindowRef.current(anchorId),
    canRememberReading: () => slot?.generation() === generation,
    detached, resumeLatest: () => pagerRef.current?.resumeLatest(),
    recovery,
    receiptScope,
    reload: () => { setReloadRevision(value => value + 1); refreshRef.current?.(); },
    runtimeRecovery, recoveryAttention, cardsError, refreshError, catchUpRequired, inputDelivery,
    messages: shown,
    rows,
    quietFeed: quietEnabled && quiet?.identity === readingIdentity ? quiet.page : undefined,
    viewRows: recoveryConversationRows(viewRows, runtimeRecovery),
    generating: !runtimeRecovery && isActivityRunning(activity),
    activeModelSelection: isActivityRunning(activity) ? activity?.modelSelection : undefined,
    stopping, stopError, stop, followRequestId,
    hasOlder,
    olderError,
    loadOlder, loadNewer,
    locateMessage,
    send,
    answer,
    sendQuotedReply,
    retry,
    discardPending,
    restorePendingToDraft,
    restoredNotice,
    clearRestoredNotice,
  };
}
