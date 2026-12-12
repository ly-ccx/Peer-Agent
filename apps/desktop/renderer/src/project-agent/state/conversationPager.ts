import { CONVERSATION_PAGE_SIZE, normalizeBotMessage, type BotChatMessage } from './botConversationState.ts';
import { ConversationTransientError, transientAvailability } from './conversationTransient.ts';
import { conversationValuesEqual } from './conversationValueEquality.ts';

type DecisionSnapshot = import('@peer-agent/protocol').BotDecisionSnapshot;
type DeliveryRead = import('@peer-agent/protocol').BotInputDeliveryRead;
type WindowCondition = import('@peer-agent/protocol').BotConversationWindowCondition;
type WindowVersion = import('@peer-agent/protocol').BotConversationWindowVersion;
interface Page extends Partial<DecisionSnapshot>, DeliveryRead, WindowVersion {
  readonly ok: boolean;
  readonly code?: string;
  readonly messages?: readonly Record<string, unknown>[];
  readonly nextCursor?: string | null;
  readonly familiarizeOffer?: unknown;
  readonly activity?: import('@peer-agent/protocol').ProjectAgentActivity | null;
  /** Renderer read/push fence, never a host activity revision or durable field. */
  readonly activityRevision?: number;
}

export interface ConversationReadingSnapshot {
  readonly messages: readonly BotChatMessage[];
  readonly nextCursor: string | null;
  readonly sourceVersion?: string;
  readonly familiarizeOffer?: unknown;
}
export interface ConversationWindow {
  readonly latest: ConversationReadingSnapshot;
  readonly anchor?: ConversationReadingSnapshot;
  readonly joinLatest?: boolean;
}

function displayMessage(message: BotChatMessage): BotChatMessage {
  if (!message.rounds.length && !message.images && !message.attachments?.some(item => item.dataUrl)) return message;
  const { images: _images, ...display } = message;
  return { ...display, rounds: [], attachments: display.attachments?.map(({ dataUrl: _inline, ...reference }) => reference) };
}

const snapshot = (page: Page, messages: readonly BotChatMessage[]): ConversationReadingSnapshot => ({
  messages, nextCursor: page.nextCursor ?? null, sourceVersion: page.sourceVersion, familiarizeOffer: page.familiarizeOffer,
});
export function conversationDisplaySnapshot(page: Page): ConversationReadingSnapshot {
  return snapshot(page, (page.messages ?? []).flatMap(row => {
    const message = normalizeBotMessage(row);
    return message ? [displayMessage(message)] : [];
  }));
}

export const CONVERSATION_REFRESH_PAGE_BUDGET = 4;
export class ConversationCatchUpRequired extends Error {
  constructor() { super('CONVERSATION_CATCH_UP_REQUIRED'); }
}

/** Recent reads and older reads share one cursor owner; stopping drops late results. */
export function createConversationPager({ read, publish, seed, onHistoryReplaced }: {
  readonly seed?: ConversationWindow;
  readonly onHistoryReplaced?: () => void;
  readonly read: (params: { latest: true; limit: number; before?: string } & WindowCondition) => Promise<Page>;
  readonly publish: (snapshot: DeliveryRead & { messages: readonly BotChatMessage[]; hasOlder: boolean; detached: boolean; unchanged?: true; historyReplaced?: true; familiarizeOffer?: unknown; activity?: import('@peer-agent/protocol').ProjectAgentActivity | null; activityRevision?: number }) => void;
}) {
  let latest = seed?.latest;
  let activity: Page['activity'];
  let detached = Boolean(seed?.anchor && !seed.joinLatest);
  let messages: readonly BotChatMessage[] = seed?.anchor && seed.joinLatest
    ? [...seed.anchor.messages, ...seed.latest.messages] : (seed?.anchor ?? latest)?.messages ?? [];
  let cursor = (seed?.anchor ?? latest)?.nextCursor ?? null;
  let initialized = Boolean(seed);
  const boundaries = new Map<string, { before?: string; next: string | null; first: boolean; sourceVersion?: string }>();
  const rememberBoundary = (items: readonly BotChatMessage[], next: string | null, before?: string, sourceVersion?: string) => {
    let seenPublic = false;
    items.forEach((message) => {
      if (message.kind !== 'agent_turn') {
        boundaries.set(message.id, { before, next, first: !seenPublic, sourceVersion });
        seenPublic = true;
      }
    });
  };
  if (seed) {
    rememberBoundary(seed.latest.messages, seed.latest.nextCursor, undefined, seed.latest.sourceVersion);
    if (seed.anchor) rememberBoundary(seed.anchor.messages, seed.anchor.nextCursor, undefined, seed.anchor.sourceVersion);
  }
  let stopped = false;
  let tail = Promise.resolve();
  let bridge: { first: Page; fetched: BotChatMessage[]; next: string; visited: Set<string>; known: Set<string>; latest: ConversationReadingSnapshot } | null = null;
  const serial = <T>(job: () => Promise<T>) => {
    const next = tail.then(async () => { if (!stopped) return await job(); });
    tail = next.then(() => {}, () => {});
    return next;
  };
  let delta: { target: string; cursor: string; rows: Map<string, BotChatMessage> } | undefined;
  const readPage = async (params: Pick<WindowCondition, 'sourceVersion' | 'deltaCursor'> & { before?: string }) => {
    const result = await read({ latest: true, limit: CONVERSATION_PAGE_SIZE, ...params });
    if (!stopped && (!result?.ok || result.availability)) {
      const availability = transientAvailability(result);
      if (availability) throw new ConversationTransientError(result?.code || availability, availability);
      throw new Error(result?.code ?? 'Conversation read failed');
    }
    return result;
  };
  const publishLatest = (page: Page) => {
    const unchanged = page.status === 'unchanged' ? true : undefined;
    activity = page.activity;
    publish({ messages, hasOlder: cursor !== null, detached, unchanged, historyReplaced: page.status === 'refresh' ? true : undefined,
      pendingInputs: page.pendingInputs, pendingInputsTotal: page.pendingInputsTotal,
      pendingInputsTruncated: page.pendingInputsTruncated, activity, activityRevision: page.activityRevision,
      ...(!unchanged ? { familiarizeOffer: latest?.familiarizeOffer } : {}) });
  };
  function applyDelta(page: Page, rows: Map<string, BotChatMessage>) {
    const previous = latest!;
    const merge = (retained: readonly BotChatMessage[]) => {
      const ids = new Set(retained.map(message => message.id));
      return [...retained.map(message => {
        const incoming = rows.get(message.id);
        return incoming && !conversationValuesEqual(message, incoming) ? incoming : message;
      }), ...Array.from(rows.values()).filter(message => !ids.has(message.id))];
    };
    const extended = merge(previous.messages);
    let start = extended.length, publicCount = 0;
    while (start) {
      const candidate = extended[--start]!;
      if (candidate.kind !== 'agent_turn' && ++publicCount === CONVERSATION_PAGE_SIZE) break;
    }
    const tail = extended.slice(start);
    const older = start > 0 ? tail[0]!.id : previous.nextCursor;
    latest = snapshot({ ...page, nextCursor: older }, tail);
    rememberBoundary(tail, older, undefined, latest.sourceVersion);
    if (!detached && rows.size) messages = merge(messages);
    publishLatest(page);
  }
  const conditional = async (sourceVersion: string): Promise<Page | undefined> => {
    for (let reads = 0; reads < CONVERSATION_REFRESH_PAGE_BUDGET; reads++) {
      const result = await readPage({ sourceVersion, ...(delta ? { deltaCursor: delta.cursor } : {}) });
      if (stopped) return;
      if (result.status === 'unchanged') {
        if (delta || result.sourceVersion !== sourceVersion) throw new Error('Conversation version did not match');
        publishLatest(result);
        return;
      }
      if (result.status !== 'delta') { delta = undefined; return result; }
      if (!result.sourceVersion || result.sourceVersion === sourceVersion || result.baseSourceVersion !== sourceVersion
        || !Array.isArray(result.messages) || typeof result.hasMore !== 'boolean'
        || (delta && delta.target !== result.sourceVersion)
        || (result.hasMore && (!result.nextCursor || result.nextCursor === delta?.cursor))) {
        delta = undefined;
        throw new Error('Conversation delta did not match');
      }
      const rows = delta?.rows ?? new Map<string, BotChatMessage>();
      for (const raw of result.messages) {
        const message = normalizeBotMessage(raw);
        if (message) rows.set(message.id, message);
      }
      if (!result.hasMore) {
        delta = undefined;
        applyDelta(result, rows);
        return;
      }
      delta = { target: result.sourceVersion, cursor: result.nextCursor!, rows };
    }
    throw new ConversationCatchUpRequired();
  };
  const page = async (before?: string) => {
    let firstRead: Page | undefined;
    if (!before && !bridge && latest?.sourceVersion) {
      firstRead = await conditional(latest.sourceVersion);
      if (!firstRead || stopped) return;
      // Core reserves refresh for a broken history boundary. A continuous
      // fallback arrives as a regular window and shares the merge path below.
      if (firstRead.status === 'refresh') {
        if (!firstRead.sourceVersion || !Array.isArray(firstRead.messages)) throw new Error('Conversation window is incomplete');
        const previous = new Map(messages.map(message => [message.id, message]));
        messages = firstRead.messages.flatMap(raw => {
          const message = normalizeBotMessage(raw);
          if (!message) return [];
          const existing = previous.get(message.id);
          return [existing && conversationValuesEqual(existing, message) ? existing : message];
        });
        latest = snapshot(firstRead, messages);
        cursor = latest.nextCursor;
        detached = false;
        boundaries.clear();
        rememberBoundary(messages, cursor, undefined, latest.sourceVersion);
        publishLatest(firstRead);
        return;
      }
    }
    // Resume bounded catch-up without publishing a false gap or restarting from the tail.
    const resumed = !before && bridge !== null;
    const work = !before ? bridge : null;
    // The Host attaches process records to their public messages. They can
    // recur on different pages, so only public rows prove cursor overlap.
    const known = work?.known ?? new Set((detached ? latest?.messages ?? [] : messages).filter(message => message.createdAt && message.kind !== 'agent_turn').map(message => message.id));
    const previousById = new Map([...latest?.messages ?? [], ...messages].map(message => [message.id, message]));
    let fetched: BotChatMessage[] = work?.fetched ?? [];
    let next = work?.next ?? before;
    let first: Page | null = work?.first ?? null;
    let fetchedLatest = work?.latest;
    const visited = work?.visited ?? new Set<string>();
    let reads = 0;
    try {
      while (true) {
        const result = firstRead ?? await readPage(next ? { before: next } : {});
        firstRead = undefined;
        reads++;
        if (stopped) return;
        if (!result?.ok) throw new Error(result?.code ?? 'Conversation read failed');
        first ??= result;
        const incoming = (result.messages ?? []).flatMap(raw => {
          const message = normalizeBotMessage(raw), previous = message && previousById.get(message.id);
          return message ? [previous && conversationValuesEqual(previous, message) ? previous : message] : [];
        });
        if (!next) fetchedLatest = snapshot(result, incoming);
        rememberBoundary(incoming, result.nextCursor ?? null, next, result.sourceVersion);
        fetched = [...incoming, ...fetched];
        if (detached && !before) break;
        if (before || !initialized || !known.size || incoming.some(message => known.has(message.id)) || !result.nextCursor) break;
        if (visited.has(result.nextCursor)) throw new Error('Conversation cursor did not advance');
        visited.add(result.nextCursor); next = result.nextCursor;
        if (reads >= CONVERSATION_REFRESH_PAGE_BUDGET) {
          bridge = { first, fetched, next, visited, known, latest: fetchedLatest! };
          throw new ConversationCatchUpRequired();
        }
      }
    } catch (error) {
      if (!(error instanceof ConversationCatchUpRequired)) bridge = null;
      throw error;
    }
    if (!before) {
      bridge = null;
      // A successful empty tail after a nonempty one is a history reset.
      if (latest?.messages.length && !fetchedLatest?.messages.length) {
        messages = []; cursor = null; detached = false; initialized = false;
        boundaries.clear();
        onHistoryReplaced?.();
      }
      latest = fetchedLatest;
      if (!resumed) activity = first?.activity;
    }
    const refreshDetached = detached && !before;
    // Direction comes from the cursor, not timestamps (which can be identical).
    const freshIds = new Set(fetched.map(message => message.id));
    // Unpersisted host cards are a snapshot, not paginated chat history.
    const retained = before || refreshDetached ? messages : messages.filter(message => !(message.kind === 'system_card'
      && !message.createdAt && message.cards.some(card => card.cardId === message.id)));
    const byId = new Map([...retained, ...fetched].map(message => [message.id, message]));
    const order = refreshDetached ? messages : before ? [...fetched, ...retained] : [...retained.filter(message => !freshIds.has(message.id)), ...fetched];
    let nextMessages = [...new Set(order.map(message => message.id))].map(id => byId.get(id)!);
    if (!resumed && first && 'activeReplyQuestionId' in first) {
      const active = first.activeReplyQuestionId;
      nextMessages = nextMessages.map(message => {
        if (!message.cards.some(card => card.cardId.startsWith('card:question:reply:') && card.resolvedState !== 'resolved'
          && card.cardId !== `card:question:reply:${active}`)) return message;
        return { ...message, cards: message.cards.map(card => card.cardId.startsWith('card:question:reply:')
          && card.cardId !== `card:question:reply:${active}` ? { ...card, resolvedState: 'resolved' as const, actions: [], resolution: { state: 'superseded' } } : card) };
      });
    }
    if (nextMessages.length !== messages.length || nextMessages.some((message, index) => message !== messages[index])) messages = nextMessages;
    if (!refreshDetached && (before || !initialized || !known.size)) cursor = first!.nextCursor ?? null;
    initialized = true;
    publish({ messages, hasOlder: cursor !== null, detached,
      ...(!before && first ? {
        pendingInputs: first.pendingInputs,
        pendingInputsTotal: first.pendingInputsTotal,
        pendingInputsTruncated: first.pendingInputsTruncated,
      } : {}),
      ...(!before && !resumed ? { familiarizeOffer: first!.familiarizeOffer, activity: first!.activity, activityRevision: first!.activityRevision } : {}) });
  };
  // The host has a before cursor only. Walk backwards from the cached tail
  // until a public row proves continuity. Never expose a gap or let repeated
  // process sidecars count as overlap. A distant checkpoint can continue on
  // the next gesture without re-reading the same four pages.
  let forward: { tail: ConversationReadingSnapshot; pages: ConversationReadingSnapshot[]; visited: Set<string> } | undefined;
  const newer = async () => {
    if (!detached || !latest) return;
    const work = forward?.tail === latest ? forward : { tail: latest, pages: [latest], visited: new Set<string>() };
    forward = work;
    const edge = messages.findLast(message => message.kind !== 'agent_turn');
    if (!edge) return;
    for (let reads = 0; ; reads++) {
      const head = work.pages.at(-1)!;
      if (head.messages.some(message => message.id === edge.id)) break;
      if (reads === CONVERSATION_REFRESH_PAGE_BUDGET) return;
      const before = head.nextCursor;
      if (!before || work.visited.has(before)) {
        forward = undefined;
        throw new Error('Conversation cursor did not reach the reading window');
      }
      const result = await readPage({ before });
      if (stopped || !detached) return;
      const rows = (result.messages ?? []).flatMap(raw => normalizeBotMessage(raw) ?? []);
      const next = snapshot(result, rows);
      work.visited.add(before);
      work.pages.push(next);
      rememberBoundary(rows, next.nextCursor, before, next.sourceVersion);
    }
    const byId = new Map(messages.map(message => [message.id, message]));
    let reachedEdge = false;
    for (const part of work.pages.reverse()) {
      for (const message of part.messages) {
        if (message.id === edge.id) reachedEdge = true;
        if (!reachedEdge && !byId.has(message.id)) continue;
        const previous = byId.get(message.id);
        if (!previous || !conversationValuesEqual(previous, message)) byId.set(message.id, message);
      }
    }
    forward = undefined;
    messages = [...byId.values()];
    detached = false;
    publish({ messages, hasOlder: cursor !== null, detached, familiarizeOffer: latest.familiarizeOffer });
  };
  let remembered: { latest: ConversationReadingSnapshot; rows: readonly BotChatMessage[]; anchorId?: string; window: ConversationWindow } | undefined;
  return {
    latestActivity: () => activity ?? null,
    latestMessageId: () => latest?.messages.reduce<string | undefined>((id, message) =>
      message.kind === 'user_input' || message.kind === 'agent_reply' ? message.id : id, undefined),
    windowFor(anchorId?: string) {
      if (!latest) return undefined;
      if (remembered?.latest === latest && remembered.rows === messages && remembered.anchorId === anchorId) return remembered.window;
      const newest = remembered?.latest === latest ? remembered.window.latest : { ...latest, messages: latest.messages.map(displayMessage) };
      const remember = (window: ConversationWindow) => {
        remembered = { latest: latest!, rows: messages, anchorId, window };
        return window;
      };
      if (!anchorId || latest.messages.some(message => message.id === anchorId)) return remember({ latest: newest });
      const index = messages.findIndex(message => message.id === anchorId);
      if (index < 0) return remember({ latest: newest });
      // Keep enough of both sides of the reading point to restore the viewport.
      // If the slice starts inside a Host page, its request cursor can replay
      // that page and the pager's stable IDs remove the intentional overlap.
      const start = Math.max(0, Math.min(index - Math.floor(CONVERSATION_PAGE_SIZE / 2), messages.length - CONVERSATION_PAGE_SIZE));
      const segment = messages.slice(start, start + CONVERSATION_PAGE_SIZE);
      const newestPublic = latest.messages.find(message => message.kind !== 'agent_turn');
      const overlap = segment.findIndex(message => message.id === newestPublic?.id);
      const joinLatest = overlap > 0;
      const latestIds = new Set(latest.messages.map(message => message.id));
      const rows = joinLatest ? segment.slice(0, overlap).filter(message => !latestIds.has(message.id)) : segment;
      const boundary = rows.map(message => boundaries.get(message.id)).find(Boolean);
      const nextCursor = boundary ? boundary.first ? boundary.next : boundary.before ?? boundary.next : cursor;
      return remember({ latest: newest, anchor: { messages: rows.map(displayMessage), nextCursor, sourceVersion: boundary?.sourceVersion }, joinLatest });
    },
    resumeLatest() {
      if (!detached || !latest || stopped) return;
      forward = undefined;
      detached = false;
      messages = latest.messages;
      cursor = latest.nextCursor;
      publish({ messages, hasOlder: cursor !== null, detached, familiarizeOffer: latest.familiarizeOffer });
    },
    newer: () => serial(newer),
    refresh: () => serial(() => page()),
    older: () => serial(async () => { if (cursor) await page(cursor); }),
    locate: (id: string, maxPages = CONVERSATION_REFRESH_PAGE_BUDGET, isActive: () => boolean = () => true) => serial(async () => {
      let pages = 0;
      if (detached && latest?.messages.some(message => message.id === id)) {
        if (!stopped && isActive()) {
          detached = false;
          messages = latest.messages;
          cursor = latest.nextCursor;
          publish({ messages, hasOlder: cursor !== null, detached });
        }
        return !stopped && isActive();
      }
      while (!stopped && isActive() && cursor && pages++ < maxPages && !messages.some(message => message.id === id)) {
        const before = cursor;
        await page(before);
        if (cursor === before) throw new Error('Conversation cursor did not advance');
      }
      return !stopped && isActive() && messages.some(message => message.id === id);
    }),
    stop: () => { stopped = true; forward = undefined; bridge = null; delta = undefined; },
  };
}
