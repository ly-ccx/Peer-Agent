import { useCallback, useEffect, useRef, useState } from 'react';
import type { BotInputDeliveryRead, MatterActivity, MatterCandidateReview, MatterDetail, MatterGroup, MatterList, MatterListPage, MatterRun, MatterSummary, ProjectAgentActivity } from '@peer-agent/protocol';
import { finalizationRefresh } from './finalizationRefresh';
import { clientApi } from '../../clientApi';
import { activityFromConversationSnapshot, isActivityRunning, mergeBotActivity } from '../state/botActivityState';
import { createConversationRefresh } from '../state/conversationRefresh';
import { createTransientRefresh, transientAvailability, transientPendingAvailability } from '../state/conversationTransient';
import { isBotDisplayInvalidation } from '../state/botSwitchViewCache';
import { readDirectSteps } from '../state/botDirectSteps.ts';
import { useBotSwitchSlot } from '../state/useBotSwitchView';
import { shouldAcceptBotActivity } from '../state/useBotConversation';

export const matterGroups = ['needsYou', 'active', 'delivered', 'cancelled'] as const;
export const INITIAL_CLOSED_MATTER_LIMIT = 30;
export const ACTIVE_MATTER_PAGE_LIMIT = 100;

export function normalizeMatterList(list: MatterList): MatterList {
  const seen = new Set<string>();
  const result = { ...list };
  for (const group of matterGroups) {
    result[group] = list[group].filter(row => {
      const legitimate = group === 'needsYou' ? row.needsYou
        : !row.needsYou && (group === 'active' ? !['delivered', 'cancelled'].includes(row.status) : row.status === group);
      if (!legitimate || seen.has(row.matterId)) return false;
      seen.add(row.matterId);
      return true;
    });
  }
  result.active = [...result.active].sort((a, b) => b.lastEffectiveChangeAt.localeCompare(a.lastEffectiveChangeAt) || b.number - a.number);
  return result;
}

type ListSnapshot = { value: MatterList | null; error: string | null };

export function useMatterList(workspaceId: string, beforeCommit: () => void) {
  const slot = useBotSwitchSlot(workspaceId);
  const before = useRef(beforeCommit);
  before.current = beforeCommit;
  const [snapshot, setSnapshot] = useState<ListSnapshot>(() => ({
    value: slot?.read('matter')?.value ?? null, error: null,
  }));
  const [loading, setLoading] = useState(false);
  const pages = useRef<Partial<Record<MatterGroup, number>>>({});
  const refresh = useRef<ReturnType<typeof createConversationRefresh> | null>(null);
  useEffect(() => {
    let live = true;
    const reviewIds = new Set<string>();
    const turns = new Map<string, string>();
    const reader = createConversationRefresh(async () => {
      setLoading(true);
      const ticket = slot?.begin('matter');
      try {
        const read = (page?: MatterListPage) => clientApi.projectMatter({
          method: 'list',
          workspaceId,
          page: { limit: INITIAL_CLOSED_MATTER_LIMIT, deliveredLimit: INITIAL_CLOSED_MATTER_LIMIT, ...page },
        });
        const first = await read();
        if (!first.ok) throw Error(first.code);
        ticket?.commit(normalizeMatterList(first));
        const list: MatterList = { ...first };
        const counts = { ...pages.current };
        await Promise.all(matterGroups.map(async group => {
          const key = `${group}Cursor` as const;
          // Load 100% of live active/needsYou matters without truncating them;
          // archive pages (delivered/cancelled) stay bounded at INITIAL_CLOSED_MATTER_LIMIT
          // and are fetched incrementally only when the user explicitly requests more history.
          const isLiveGroup = group === 'active' || group === 'needsYou';
          const remainingLive = isLiveGroup ? Math.max(0, first.activeCount - INITIAL_CLOSED_MATTER_LIMIT) : 0;
          const additional = isLiveGroup && remainingLive > 0
            ? Math.ceil(remainingLive / ACTIVE_MATTER_PAGE_LIMIT) : 0;
          const budget = Math.max(additional, counts[group] ?? 0);
          for (let index = 0; index < budget && list[key] && live; index++) {
            const pageSize = isLiveGroup ? ACTIVE_MATTER_PAGE_LIMIT : INITIAL_CLOSED_MATTER_LIMIT;
            const next = await read({
              limit: pageSize,
              deliveredLimit: pageSize,
              [key]: list[key],
            });
            if (!next.ok) throw Error(next.code);
            list[group] = [...list[group], ...next[group]];
            list[key] = next[key];
          }
        }));
        if (!live) return;
        reviewIds.clear();
        for (const m of [...list.active, ...list.needsYou]) {
          if (m.finalizationState || m.candidateReview) reviewIds.add(m.matterId);
        }
        for (const id of turns.keys()) if (!reviewIds.has(id)) turns.delete(id);
        before.current();
        setSnapshot({ value: normalizeMatterList(list), error: null });
      } catch (error) {
        const code = error instanceof Error ? error.message : 'MATTER_UNAVAILABLE';
        ticket?.fail(code);
        if (!live) return;
        setSnapshot(previous => ({ value: isBotDisplayInvalidation(code) ? null : previous.value, error: code }));
      } finally {
        if (live) setLoading(false);
      }
    }, { delayMs: 25 });
    refresh.current = reader;
    // The live wake guard can change without a document revision. Refresh only
    // on turn boundaries for Matter threads in this workspace, never on deltas.
    const offActivity = clientApi.onProjectAgentActivity?.(event => {
      const id = event.conversationId;
      if (!id || event.workspaceId !== workspaceId || !reviewIds.has(id)) return;
      const terminal = ['done', 'error', 'stopped', 'disposed'].includes(event.phase);
      if (!terminal && turns.get(id) === event.turnId) return;
      if (terminal) turns.delete(id);
      else turns.set(id, event.turnId);
      void reader.request();
    });
    const offMatter = clientApi.onProjectMatterChanged?.(event => {
      if (event.workspaceId === workspaceId) void reader.request();
    });
    const offBot = clientApi.onProjectAgentChanged?.(event => {
      if (!event.workspaceIds?.length || event.workspaceIds.includes(workspaceId)) void reader.request();
    });
    void reader.start();
    return () => { live = false; reader.stop(); offMatter?.(); offBot?.(); offActivity?.(); };
  }, [workspaceId, slot]);
  const reload = useCallback(() => refresh.current?.request(), []);
  const loadMore = (groups: readonly MatterGroup[]) => {
    for (const group of groups) pages.current[group] = (pages.current[group] ?? 0) + 1;
    return reload();
  };
  return { ...snapshot, loading, reload, loadMore };
}

export function mergeActivities(current: readonly MatterActivity[], next: readonly MatterActivity[]) {
  const bySequence = new Map(current.map(activity => [activity.seq, activity]));
  for (const activity of next) bySequence.set(activity.seq, activity);
  return [...bySequence.values()].sort((left, right) => left.seq - right.seq);
}

export const matterRunKey = (run: MatterRun) => `${run.sessionId}:${run.followUpEpoch}`;
export const matterDisplayTitle = (matter: Pick<MatterSummary, 'number' | 'title'>) => `#${matter.number} ${matter.title}`;

export function resolveReviewStartedAt(input: {
  readonly activity?: ProjectAgentActivity | null;
  readonly candidateReview?: MatterCandidateReview | null;
  readonly latestRun?: Pick<MatterRun, 'updatedAt'> | null;
}): string | undefined {
  const candidates = [
    isActivityRunning(input.activity ?? null) ? input.activity?.startedAt : undefined,
    input.candidateReview?.startedAt,
    input.latestRun?.updatedAt,
  ];
  for (const value of candidates) {
    if (typeof value === 'string' && value.trim() && Number.isFinite(Date.parse(value))) {
      return value;
    }
  }
  return undefined;
}

type ThreadMessageCard = { readonly kind: string; readonly resolvedState?: string };
type ThreadMessage = { id: string; turnId?: string; inputId?: string; kind: string; content: string; createdAt: string; pending?: true; cards?: readonly ThreadMessageCard[]; directSteps?: readonly import('@peer-agent/protocol').BotDirectStep[] };
type DetailSnapshot = BotInputDeliveryRead & { value: MatterDetail | null; messages: readonly ThreadMessage[]; activity: ProjectAgentActivity | null; threadError: string | null; error: string | null };

function readThreadCards(value: unknown): readonly ThreadMessageCard[] | undefined {
  if (!Array.isArray(value) || value.length === 0) return undefined;
  const cards: ThreadMessageCard[] = [];
  for (const item of value) {
    if (!item || typeof item !== 'object') continue;
    const record = item as Record<string, unknown>;
    if (typeof record.kind !== 'string' || !record.kind) continue;
    cards.push({
      kind: record.kind,
      ...(typeof record.resolvedState === 'string' ? { resolvedState: record.resolvedState } : {}),
    });
  }
  return cards.length ? cards : undefined;
}

function threadMessages(rows: readonly Record<string, unknown>[]): ThreadMessage[] {
  return rows.flatMap((row): ThreadMessage[] => {
    if (typeof row.id !== 'string' || typeof row.createdAt !== 'string') return [];
    const kind = typeof row.kind === 'string' ? row.kind : '';
    const cards = readThreadCards(row.cards);
    if (kind === 'system_card' && cards) {
      return [{ id: row.id, kind, content: typeof row.content === 'string' ? row.content : '', createdAt: row.createdAt, cards }];
    }
    if (typeof row.content !== 'string' || (kind !== 'agent_reply' && kind !== 'user_input')) return [];
    return [{
      id: row.id,
      inputId: typeof row.inputId === 'string' ? row.inputId : undefined,
      kind,
      content: row.content,
      createdAt: row.createdAt,
      ...(cards ? { cards } : {}),
      ...(kind === 'agent_reply' && typeof row.turnId === 'string' ? { turnId: row.turnId, directSteps: readDirectSteps(row.directSteps) } : {}),
    }];
  });
}

export function useMatterDetail(workspaceId: string | null, matterId: string | null, logical = false) {
  const [snapshot, setSnapshot] = useState<DetailSnapshot & { matterId: string }>({
    matterId: '', value: null, messages: [], activity: null, error: null, threadError: null,
  });
  const refresh = useRef<ReturnType<typeof createConversationRefresh> | null>(null);
  const transientRetry = useRef<ReturnType<typeof createTransientRefresh> | null>(null);
  const runPages = useRef(0);
  const activityPages = useRef(0);
  useEffect(() => {
    if (!workspaceId || !matterId) return;
    let live = true;
    let current: MatterDetail | null = null;
    let pushRevision = 0;
    let historyWithheld = false;
    runPages.current = 0;
    activityPages.current = 0;
    let refreshNow = () => {};
    const transient = createTransientRefresh({
      schedule: (ms, run) => {
        const timer = setTimeout(run, ms);
        return () => clearTimeout(timer);
      },
      onExhausted: () => {},
      onRetry: () => refreshNow(),
    });
    transientRetry.current = transient;
    // Reads are serialized. Discard an in-flight page set if its facts were invalidated.
    let generation = 0;
    const reader = createConversationRefresh(async () => {
      const version = generation;
      const stale = () => !live || version !== generation;
      try {
        // Re-project the visible window on invalidation so revoked bodies cannot survive in the renderer.
        const count = runPages.current;
        const result = await clientApi.projectMatter({ method: 'get', workspaceId, matterId, page: {} });
        if (!result.ok) throw Error(result.code);
        if (stale()) return;
        const runs = [...result.runs];
        let nextRunOffset = result.nextRunOffset;
        for (let page = 0; page < count && nextRunOffset !== null && live; page++) {
          const next = await clientApi.projectMatter({ method: 'get', workspaceId, matterId, page: { activityLimit: 1, runOffset: nextRunOffset } });
          if (!next.ok) throw Error(next.code);
          runs.push(...next.runs);
          nextRunOffset = next.nextRunOffset;
        }
        if (stale()) return;
        let activities = result.activityPage?.items ?? result.activities;
        let before = result.activityPage?.nextCursor;
        for (let page = 0; page < activityPages.current && before && live; page++) {
          const older = await clientApi.projectMatter({ method: 'get', workspaceId, matterId, page: { activityCursor: before, runLimit: 1 } });
          if (!older.ok) throw Error(older.code);
          activities = mergeActivities(older.activityPage.items, activities);
          before = older.activityPage.nextCursor;
        }
        if (stale()) return;
        current = { ...result, runs: [...new Map(runs.map(run => [matterRunKey(run), run])).values()], nextRunOffset,
          activities, nextActivitySeq: before ? activities[0]?.seq ?? null : null };
        recovery.update(current.runs[0]?.finalizationState);
        const value = current;
        setSnapshot(old => ({
          ...(old.matterId === matterId ? old : {}),
          matterId,
          value,
          error: null,
          threadError: old.matterId === matterId ? old.threadError : null,
          messages: old.matterId === matterId ? old.messages : [],
          activity: old.matterId === matterId ? old.activity : null,
        }));
      } catch (error) {
        if (stale()) return;
        const code = error instanceof Error ? error.message : 'MATTER_UNAVAILABLE';
        if (['NOT_FOUND', 'MEMORY_ERASURE_PENDING', 'MEMORY_REFERENCE_UNAVAILABLE', 'UNSUPPORTED_SCHEMA', 'INVALID_CURSOR', 'MATTER_READ_REVOKED'].includes(code)) { current = null; recovery.update(); }
        setSnapshot(old => ({
          ...(current && old.matterId === matterId ? old : {}),
          matterId,
          value: current,
          error: code,
          threadError: null,
          messages: current && old.matterId === matterId ? old.messages : [],
          activity: current && old.matterId === matterId ? old.activity : null,
        }));
      }
      if (!live || !current || logical) return;
      try {
        const readRevision = pushRevision;
        const thread = await clientApi.projectAgentReadConversation({ workspaceId, matterId, limit: 30 });
        if (stale()) return;
        if (thread.code === 'MATTER_HISTORY_WITHHELD') {
          historyWithheld = true;
          transient.reset();
          setSnapshot(old => ({ ...old, messages: [], pendingInputs: [], deliveryBlocker: null, activity: null, threadError: 'MATTER_HISTORY_WITHHELD' }));
          return;
        }
        if (thread.ok) historyWithheld = false;
        const incomingActivity = thread.ok
          ? (thread.activity && !shouldAcceptBotActivity(thread.activity, workspaceId, matterId) ? null : thread.activity)
          : undefined;
        const messageAvailability = !thread.ok ? transientAvailability(thread) : null;
        const queueAvailability = transientPendingAvailability(thread);
        if (messageAvailability) {
          const exhausted = transient.note('messages');
          setSnapshot(old => ({
            ...old,
            messages: old.matterId === matterId ? old.messages : [],
            activity: old.matterId === matterId ? old.activity : null,
            threadError: exhausted ? thread.code ?? 'MATTER_UNAVAILABLE' : null,
            pendingInputsErrorCode: exhausted && queueAvailability
              ? thread.pendingInputsErrorCode ?? old.pendingInputsErrorCode
              : old.pendingInputsErrorCode,
          }));
          return;
        }
        if (queueAvailability) {
          const exhausted = transient.note('queue');
          setSnapshot(old => ({
            ...old,
            messages: thread.ok ? threadMessages(thread.messages ?? []) : old.messages,
            activity: thread.ok
              ? activityFromConversationSnapshot(
                old.matterId === matterId ? old.activity : null,
                incomingActivity,
                workspaceId,
                readRevision,
                pushRevision,
              )
              : (old.matterId === matterId ? old.activity : null),
            pendingInputs: old.matterId === matterId ? old.pendingInputs : undefined,
            ...(thread.ok && 'deliveryBlocker' in thread ? { deliveryBlocker: thread.deliveryBlocker } : {}),
            pendingInputsErrorCode: exhausted
              ? thread.pendingInputsErrorCode ?? old.pendingInputsErrorCode
              : old.pendingInputsErrorCode,
            threadError: thread.ok ? null : old.threadError,
          }));
          return;
        }
        transient.reset();
        setSnapshot(old => ({
          ...old,
          messages: thread.ok ? threadMessages(thread.messages ?? []) : old.messages,
          activity: thread.ok
            ? activityFromConversationSnapshot(
              old.matterId === matterId ? old.activity : null,
              incomingActivity,
              workspaceId,
              readRevision,
              pushRevision,
            )
            : (old.matterId === matterId ? old.activity : null),
          pendingInputs: thread.ok && thread.pendingInputs ? thread.pendingInputs : old.pendingInputs,
          ...(thread.ok && 'deliveryBlocker' in thread ? { deliveryBlocker: thread.deliveryBlocker } : {}),
          pendingInputsErrorCode: thread.ok ? thread.pendingInputsErrorCode : old.pendingInputsErrorCode,
          threadError: thread.ok ? null : thread.code ?? 'MATTER_UNAVAILABLE',
        }));
      } catch {
        if (!stale()) setSnapshot(old => ({ ...old, threadError: 'MATTER_UNAVAILABLE' }));
      }
    }, { delayMs: 20 });
    const recovery = finalizationRefresh(() => { void reader.request(); }, document);
    refresh.current = reader;
    refreshNow = () => { void reader.start(); };
    const offMatter = clientApi.onProjectMatterChanged?.(event => {
      if (event.workspaceId === workspaceId && event.matterId === matterId) { generation++; void reader.request(); }
    });
    const offBot = clientApi.onProjectAgentChanged?.(event => {
      if (event.workspaceIds?.length && !event.workspaceIds.includes(workspaceId)) return;
      if (event.memoryPolicyChanged) {
        generation++;
        recovery.update();
        current = null;
        setSnapshot({ matterId, value: null, messages: [], activity: null, error: null, threadError: null });
      }
      void reader.request();
    });
    const offThread = clientApi.onProjectAgentConversationChanged?.(event => {
      if (!event.workspaceIds?.length || event.workspaceIds.includes(workspaceId)) {
        transient.reset();
        void reader.request();
      }
    });
    let activeWake: string | undefined;
    const offActivity = clientApi.onProjectAgentActivity?.(event => {
      if (!live || historyWithheld || !shouldAcceptBotActivity(event, workspaceId, matterId)) return;
      pushRevision += 1;
      setSnapshot(old => old.matterId === matterId
        ? { ...old, activity: mergeBotActivity(old.activity, event, workspaceId) }
        : { matterId, value: null, messages: [], activity: mergeBotActivity(null, event, workspaceId), error: null, threadError: null });
      // Read the host's live guard once per turn, never infer a running wake from a text delta.
      const starting = current?.runs[0]?.finalizationState?.kind === 'queued' && activeWake !== event.turnId;
      if (starting) activeWake = event.turnId;
      if (starting || ['awaiting_permission', 'done', 'error', 'stopped', 'disposed'].includes(event.phase)) {
        void reader.request();
      }
    });
    void reader.request();
    return () => { live = false; recovery.stop(); refresh.current = null; transient.stop(); reader.stop(); offMatter?.(); offBot?.(); offThread?.(); offActivity?.(); };
  }, [workspaceId, matterId, logical]);
  const reload = useCallback(() => {
    transientRetry.current?.reset();
    void refresh.current?.start();
  }, []);
  const loadRuns = () => { runPages.current++; return reload(); };
  const current: DetailSnapshot = snapshot.matterId === matterId
    ? snapshot
    : { value: null, messages: [], activity: null, threadError: null, error: null };
  const seen = new Set(current.messages.flatMap(message => [message.id, message.inputId ? `input-${message.inputId}` : message.id]));
  const waiting = (current.pendingInputs ?? []).flatMap((item): ThreadMessage[] => {
    const id = `input-${item.inputId}`;
    if (item.threadTarget.kind !== 'matter' || item.threadTarget.matterId !== matterId || seen.has(id)) return [];
    seen.add(id);
    return [{ id, kind: 'user_input', content: item.text, createdAt: item.createdAt, pending: true }];
  });
  return { ...current, messages: [...current.messages, ...waiting], reload, loadActivities: () => { activityPages.current++; return reload(); }, loadRuns };
}

/** Keep the same identity on ambiguous transport failures. A changed payload is a new operation. */
export function createMatterOperationIds(create: () => string = () => crypto.randomUUID()) {
  let last: { signature: string; id: string } | undefined;
  return {
    for(request: unknown) {
      const signature = JSON.stringify(request);
      if (last?.signature !== signature) last = { signature, id: create() };
      return last.id;
    },
    clear() { last = undefined; },
  };
}
