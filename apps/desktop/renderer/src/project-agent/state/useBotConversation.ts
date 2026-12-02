import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { TranslationKey } from '@peer-agent/i18n';
import { clientApi } from '../../clientApi';
import { useInputRecoverySession, useInputRecoveryState } from './useInputRecovery';
import { conversationInputKeys } from './inputRecoveryProjection';
import { projectBotRecoveryStatus, projectInputWasReceived, type ProjectAgentSubmitInputResult } from '@peer-agent/protocol';
import type { BotInputDeliveryRead, ProjectAgentActivity } from '@peer-agent/protocol';
import { attachBotProcesses, isActivityRunning, mergeBotActivity, visibleBotActivity, activityFromConversationSnapshot } from './botActivityState';
import { recoveryConversationRows } from './recoveryConversationRows.ts';
import { awaitingInputAnswered, continuousReplyRows, type AwaitingBotInput } from './botReplyContinuity';
import { questionForInput, hideAcknowledgedQuestions } from './botQuestionState';
import { createConversationRefresh } from './conversationRefresh.ts';
import { ConversationCatchUpRequired, createConversationPager } from './conversationPager.ts';
import { mergeConversationCards, statusAfterRefreshFailure } from './conversationSections.ts';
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

export function useBotConversation(workspaceId: string) {
  const [messages, setMessages] = useState<readonly BotChatMessage[]>([]);
  const [familiarizeOffer, setFamiliarizeOffer] = useState<FamiliarizeOffer | null>(null);
  const session = useInputRecoverySession(workspaceId);
  const recovery = { session, state: useInputRecoveryState(session, conversationInputKeys) };
  const [inputDelivery, setInputDelivery] = useState<BotInputDeliveryRead>({});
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
  const pending = useMemo(() => mergePendingInputs(inputDelivery.pendingInputs ?? [], localPending),
    [inputDelivery.pendingInputs, localPending]);
  const [restoredNotice, setRestoredNotice] = useState<TranslationKey | null>(null);
  const [status, setStatus] = useState<BotConversationStatus>('loading');
  const [cards, setCards] = useState<readonly Record<string, unknown>[]>([]);
  const [cardsError, setCardsError] = useState(false);
  const [recoveryAttention, setRecoveryAttention] = useState(false);
  const [runtimeRecovery, setRuntimeRecovery] = useState<import('@peer-agent/protocol').BotRecoveryStatus | null>(null);
  const [refreshError, setRefreshError] = useState(false);
  const [catchUpRequired, setCatchUpRequired] = useState(false);
  const [awaitingInputs, setAwaitingInputs] = useState<readonly AwaitingBotInput[]>([]);
  const [hasOlder, setHasOlder] = useState(false);
  const [olderError, setOlderError] = useState(false);
  const [activity, setActivity] = useState<ProjectAgentActivity | null>(null);
  const [stopping, setStopping] = useState(false);
  const [stopError, setStopError] = useState(false);
  const followRequestId = 0;
  const pagerRef = useRef<ReturnType<typeof createConversationPager> | null>(null);
  const generationRef = useRef(0);
  const activityEventRef = useRef(0);
  const replyIdentitiesRef = useRef(new Map<string, string>());
  const projectionRef = useRef<Parameters<typeof projectConversationRows>[1]>(null);
  const refreshRef = useRef<(() => void) | null>(null);

  const dropEchoed = useCallback((next: readonly BotChatMessage[]) => {
    const userInputs = next.filter(message => message.kind === 'user_input');
    recovery.session.observeReceived(
      userInputs.flatMap(message =>
        message.inputId ? [message.inputId] : message.id.startsWith('input-') ? [message.id.slice(6)] : []),
      userInputs.flatMap(message =>
        message.answerTo ? [{ answerTo: message.answerTo, text: message.content }] : []),
    );
  }, [recovery.session]);

  useEffect(() => { if (recovery.state.ready) dropEchoed(messages); }, [dropEchoed, messages, recovery.state.ready]);

  useEffect(() => {
    const ticket = generationRef.current + 1;
    generationRef.current = ticket;
    projectionRef.current = null;
    setMessages([]);
    setInputDelivery({});
    setFamiliarizeOffer(null);
    setAwaitingInputs([]);
    setHasOlder(false);
    setOlderError(false);
    setStatus('loading');
    setRuntimeRecovery(null); setRecoveryAttention(false);
    setCards([]); setCardsError(false); setRefreshError(false); setCatchUpRequired(false);
    setActivity(null); setStopping(false); setStopError(false); setRestoredNotice(null);
    replyIdentitiesRef.current = new Map();
    const pager = createConversationPager({
      read: async params => {
        const revision = activityEventRef.current;
        const result = await clientApi.projectAgentReadConversation({ workspaceId, ...params, presentationOnly: true, view: 'interactions' });
        if (generationRef.current === ticket && !params.before) {
          setRuntimeRecovery(result.recovery ?? null);
          setRecoveryAttention(result.recoveryAttention === true);
          // Blockers are independent of transcript availability. Queue errors retain the last receipt list.
          setInputDelivery(previous => ({
            ...previous,
            ...('deliveryBlocker' in result ? { deliveryBlocker: result.deliveryBlocker } : {}),
            pendingInputsErrorCode: result.pendingInputsErrorCode ?? (!result.ok ? previous.pendingInputsErrorCode : undefined),
          }));
        }
        // Carry the read fence to publication; never clear live state before its messages.
        return { ...result, activityRevision: revision };
      },
      publish: snapshot => {
        if (generationRef.current !== ticket) return;
        setMessages(snapshot.messages);
        if (snapshot.pendingInputs) setInputDelivery(previous => ({
          ...previous,
          pendingInputs: snapshot.pendingInputs,
          pendingInputsTotal: snapshot.pendingInputsTotal,
          pendingInputsTruncated: snapshot.pendingInputsTruncated,
          pendingInputsErrorCode: undefined,
        }));
        setActivity(current => activityFromConversationSnapshot(current, snapshot.activity, workspaceId,
          snapshot.activityRevision, activityEventRef.current));
        dropEchoed(snapshot.messages);
        setHasOlder(snapshot.hasOlder);
        if ('familiarizeOffer' in snapshot) setFamiliarizeOffer(readFamiliarizeOffer(snapshot.familiarizeOffer));
        setStatus('ready');
        setRefreshError(false);
      },
    });
    pagerRef.current = pager;
    const cardRefresh = createConversationRefresh(async () => {
      try {
        const result = await clientApi.projectAgentReadConversation({ workspaceId, view: 'cards' });
        if (generationRef.current !== ticket) return;
        setRecoveryAttention(result.recoveryAttention === true);
        setRuntimeRecovery(result.recovery ?? (!result.ok && result.code?.startsWith('coordination_') ? projectBotRecoveryStatus(result.code) : null));
        if (!result.ok) { setCardsError(true); return; }
        setCards(result.cards ?? []); setCardsError(false);
      } catch { if (generationRef.current === ticket) setCardsError(true); }
    }, { delayMs: 80 });
    let pausedCatchUp = false;
    const refresh = createConversationRefresh(async () => {
      if (pausedCatchUp) return;
      let updated = false;
      try { await pager.refresh(); updated = true; }
      catch (error) { if (generationRef.current === ticket) {
        pausedCatchUp = error instanceof ConversationCatchUpRequired;
        setCatchUpRequired(pausedCatchUp); setRefreshError(!pausedCatchUp); setStatus(statusAfterRefreshFailure);
      } }
      if (generationRef.current === ticket) {
        void cardRefresh.request();
        if (updated) { setCatchUpRequired(false); void clientApi.projectAgentMarkRead({ workspaceId }).catch(() => {}); }
      }
    }, { delayMs: 80 });
    const onChange = (event: { workspaceIds?: readonly string[] }) => {
      const ids = event?.workspaceIds ?? [];
      if (ids.length > 0 && !ids.includes(workspaceId)) return;
      if (pausedCatchUp) void cardRefresh.request(); else void refresh.request();
    };
    refreshRef.current = () => { pausedCatchUp = false; void refresh.request(); };
    const offMessages = clientApi.onProjectAgentConversationChanged(onChange);
    const offFacts = clientApi.onProjectAgentChanged(onChange);
    const offActivity = clientApi.onProjectAgentActivity(event => {
      if (generationRef.current !== ticket || event.workspaceId !== workspaceId) return;
      activityEventRef.current += 1;
      setActivity(current => mergeBotActivity(current, event, workspaceId));
      if (['awaiting_permission', 'done', 'error', 'stopped', 'disposed'].includes(event.phase)) onChange({ workspaceIds: [workspaceId] });
    });
    void refresh.request();
    return () => {
      refresh.stop();
      cardRefresh.stop();
      pager.stop();
      if (pagerRef.current === pager) pagerRef.current = null;
      refreshRef.current = null;
      generationRef.current += 1;
      offMessages?.();
      offFacts?.();
      offActivity?.();
    };
  }, [dropEchoed, workspaceId]);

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

  const decorated = useMemo(() => mergeConversationCards(messages, cardsError ? [] : cards), [messages, cards, cardsError]);
  const received = useCallback((result: ProjectAgentSubmitInputResult, ticket: number) => {
    const input = result.input;
    if (generationRef.current === ticket && input && projectInputWasReceived(result, workspaceId, input.inputId)) {
      setAwaitingInputs(current => [...current.filter(item => item.inputId !== input.inputId), {
        inputId: input.inputId, ...(!result.ok ? { deliveryIssue: true } : {}),
      }]);
    }
    return result;
  }, [workspaceId]);
  const clearRestoredNotice = useCallback(() => setRestoredNotice(null), []);
  const send = useCallback(async (_text?: string, quoteRefs: readonly string[] = []) => {
    const ticket = generationRef.current;
    setRestoredNotice(null);
    const answerTo = questionForInput(applyOptimistic(decorated, pending), quoteRefs);
    const result = await recovery.session.send({ quoteRefs, answerTo });
    if (generationRef.current === ticket && result.code === 'QUESTION_CLOSED') {
      const draft = recovery.session.getSnapshot().draft;
      if (draft.text || draft.quote || draft.attachments.length || draft.taskRefs?.length || draft.resourceFeedback?.length) {
        setRestoredNotice('projectAgent.chat.restoredClosedQuestionNotice');
      }
    }
    return received(result, ticket);
  }, [recovery.session, decorated, pending, received]);
  const answer = useCallback(async (text: string, answerTo?: string) => {
    const ticket = generationRef.current;
    return received(await recovery.session.send({ text, answerTo, useDraft: false }), ticket);
  }, [recovery.session, received]);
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

  const offered = useMemo(() => familiarizeOffer && pending.length === 0 && !decorated.some(message => ['user_input', 'agent_reply'].includes(message.kind))
    ? [...decorated, familiarizeMessage(familiarizeOffer, decorated[decorated.length - 1]?.createdAt || '')]
    : decorated, [familiarizeOffer, decorated, pending.length]);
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
    if (!isActivityRunning(activity) || !activity || stopping) return;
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
    recovery,
    reload: () => refreshRef.current?.(),
    runtimeRecovery, recoveryAttention, cardsError, refreshError, catchUpRequired, inputDelivery,
    messages: shown,
    rows,
    viewRows: recoveryConversationRows(viewRows, runtimeRecovery),
    generating: !runtimeRecovery && isActivityRunning(activity),
    activeModelSelection: isActivityRunning(activity) ? activity?.modelSelection : undefined,
    stopping, stopError, stop, followRequestId,
    hasOlder,
    olderError,
    loadOlder,
    locateMessage,
    send,
    answer,
    retry,
    discardPending,
    restorePendingToDraft,
    restoredNotice,
    clearRestoredNotice,
  };
}
