import { parseQuietReply, withoutGrowingQuietMarker, type ProjectAgentActivity } from '@peer-agent/protocol';
import { normalizeBotMessage, conversationRows } from './botConversationState.ts';
import type { BotChatMessage, BotToolRound, ConversationRow, ConversationDisplayRow } from './botConversationState';
import { botNarration } from './botNarrationState.ts';

const TERMINAL = new Set(['done', 'error', 'stopped', 'disposed']);
export const isActivityRunning = (activity: ProjectAgentActivity | null) => Boolean(activity && !TERMINAL.has(activity.phase));

function normalizeActivity(incoming: ProjectAgentActivity): ProjectAgentActivity {
  if (Array.isArray(incoming.segments) && Array.isArray(incoming.replyTo) && typeof incoming.replyText === 'string') {
    return incoming;
  }
  return {
    ...incoming,
    segments: Array.isArray(incoming.segments) ? incoming.segments : [],
    replyTo: Array.isArray(incoming.replyTo) ? incoming.replyTo : [],
    replyText: typeof incoming.replyText === 'string' ? incoming.replyText : '',
  };
}

/** Push and read snapshots share this ordering boundary; late reads cannot rewind a turn. */
export function mergeBotActivity(current: ProjectAgentActivity | null, incoming: ProjectAgentActivity | null | undefined, workspaceId: string): ProjectAgentActivity | null {
  if (!incoming || incoming.workspaceId !== workspaceId || !incoming.turnId || !Number.isFinite(incoming.revision)) return current;
  const normalized = normalizeActivity(incoming);
  if (!current) return normalized;
  if (current.turnId === normalized.turnId) return normalized.revision > current.revision ? normalized : current;
  if (normalized.startedAt < current.startedAt) return current;
  if (normalized.startedAt === current.startedAt && normalized.revision <= current.revision && current.phase !== 'disposed') return current;
  return normalized;
}

/** A read may retire activity only alongside its messages and before any newer push. */
export function activityFromConversationSnapshot(current: ProjectAgentActivity | null, incoming: ProjectAgentActivity | null | undefined,
  workspaceId: string, readRevision: number | undefined, pushRevision: number): ProjectAgentActivity | null {
  if (incoming === null && readRevision !== undefined && readRevision === pushRevision) return null;
  return mergeBotActivity(current, incoming, workspaceId);
}

function displayReplyText(raw: string, final: boolean): string {
  const parsed = parseQuietReply(raw);
  if (parsed.isQuiet) return parsed.leadingText;
  if (final) return raw;
  const visible = withoutGrowingQuietMarker(raw);
  return visible === raw ? raw : parseQuietReply(visible).leadingText;
}

/** Apply the same sentinel projection to both delivered snapshots and live text. */
export function displayActivity(activity: ProjectAgentActivity): ProjectAgentActivity | null {
  const raw = activity.replyText ?? '';
  const final = TERMINAL.has(activity.phase);
  const replyText = displayReplyText(raw, final);
  const segments = activity.segments ?? [];
  if (activity.phase === 'done' && parseQuietReply(raw).isPureQuiet && !segments.some(segment => segment.kind === 'tool')) return null;
  const displaySegments = segments.flatMap<ProjectAgentActivity['segments'][number]>(segment => {
    if (segment.kind !== 'text') return [segment];
    const text = displayReplyText(segment.text, final);
    return text ? [text === segment.text ? segment : { ...segment, text }] : [];
  });
  if (replyText === raw && segments.length === displaySegments.length
      && segments.every((segment, index) => segment === displaySegments[index])) return activity;
  const phase = raw && !replyText && activity.phase === 'responding' ? 'thinking' : activity.phase;
  return { ...activity, phase, replyText, segments: displaySegments };
}

export function visibleBotActivity(activity: ProjectAgentActivity | null, messages: readonly BotChatMessage[]): ProjectAgentActivity | null {
  if (!activity || activity.phase === 'disposed') return null;
  if (messages.some(message => message.turnId === activity.turnId && (message.kind === 'agent_reply'
    || message.kind === 'system_card' && message.cards.some(card => ['agent_stopped', 'agent_unavailable'].includes(card.kind))))) return null;
  const visible = displayActivity(activity);
  if (!visible) return null;
  const delivering = visible.phase === 'done' && Boolean((visible.replyText ?? '').trim());
  if (!delivering && TERMINAL.has(visible.phase) && messages.some(message => message.id === visible.turnId)) return null;
  return visible;
}

/** Folding a historical failure changes the thread, never the identity of its detail record. */
export function replyDetailsRow(id: string | null, rows: readonly ConversationDisplayRow[], messages: readonly BotChatMessage[]): ConversationDisplayRow | undefined {
  if (!id) return undefined;
  const exact = rows.find(row => row.type === 'message' && row.message.id === id);
  if (exact) return exact;
  const canonical = messages.find(message => message.id === id && message.kind !== 'agent_turn');
  if (canonical) return attachBotProcesses([{ type: 'message', message: canonical }], messages, null)[0];
  const handoff = [...rows].reverse().find(row => row.type === 'activity' ? row.activity.turnId === id
    : row.type === 'message' && row.message.turnId === id);
  if (handoff) return handoff;
  const delivered = [...messages].reverse().find(message => message.turnId === id && message.kind !== 'agent_turn');
  return delivered ? attachBotProcesses([{ type: 'message', message: delivered }], messages, null)[0] : undefined;
}

/** A selected page keeps current interrupted Activity alongside complete durable rounds. */
export function replyDetailsFromPage(id: string, page: { readonly ok: boolean; readonly messages?: readonly Record<string, unknown>[];
  readonly activity?: ProjectAgentActivity | null; readonly processMessageId?: string | null }): ConversationDisplayRow | undefined {
  const messages = (page.ok ? page.messages ?? [] : []).map(normalizeBotMessage).filter((message): message is BotChatMessage => message !== null);
  const selectedId = page.processMessageId || id;
  const rows = attachBotProcesses(conversationRows(messages), messages, page.activity ?? null);
  const row = replyDetailsRow(selectedId, rows, messages);
  if (row) return row;
  // Silent predecessors have no reading-column bubble but their selected
  // process page still carries the authoritative turn and tool rounds.
  const turn = messages.find(message => message.kind === 'agent_turn' && message.id === selectedId);
  return turn ? attachBotProcesses([{ type: 'message', message: turn }], messages, null)[0] : undefined;
}

/** Durable receipt, internal slices and unrelated wakes cannot answer a user input. */
export function hasReplyForInput(messages: readonly BotChatMessage[], inputId: string): boolean {
  return answeredInputIds(messages).has(`input-${inputId}`);
}

/** Explicit answer anchors take precedence over the full batch admitted to a turn. */
export function answeredInputIds(messages: readonly BotChatMessage[]): ReadonlySet<string> {
  const turns = new Map(messages.filter(message => message.kind === 'agent_turn').map(message => [message.id, message.replyTo]));
  return new Set(messages.filter(message => message.kind === 'agent_reply' || message.kind === 'system_card'
    && message.cards.some(card => ['question', 'agent_stopped', 'agent_unavailable'].includes(card.kind)))
    .flatMap(message => message.replyTo.length ? message.replyTo : !message.proactive && message.turnId ? turns.get(message.turnId) ?? [] : []));
}

/** Linear handoff projection: streaming updates must not scan history once per reply. */
export function attachBotProcesses(rows: readonly ConversationRow[], messages: readonly BotChatMessage[], activity: ProjectAgentActivity | null): ConversationRow[] {
  const byTurn = new Map(messages.filter(message => message.kind === 'agent_turn').map(message => [message.id, message]));
  const legacy = new Map<string, readonly BotToolRound[]>();
  let preceding: readonly BotToolRound[] = [];
  for (const message of messages) {
    if (message.kind === 'user_input') preceding = [];
    else if (message.kind === 'agent_turn') preceding = message.rounds;
    else if (message.kind === 'agent_reply' && !message.turnId) legacy.set(message.id, preceding);
  }
  const narrated = new Set<string>();
  return rows.filter(row => row.type !== 'message' || row.message.kind !== 'agent_turn'
    || row.message.id !== activity?.turnId || !isActivityRunning(activity)).map(row => {
    if (row.type !== 'message' || row.message.kind === 'user_input') return row;
    const turn = row.message.kind === 'agent_turn' ? row.message : row.message.turnId ? byTurn.get(row.message.turnId) : undefined;
    const processRounds = turn?.rounds ?? legacy.get(row.message.id) ?? [];
    // Completed calls carry host clocks in history. Interrupted activity may also
    // contain a preparing call that never reached dispatch or persisted rounds.
    const persistedProcess = Boolean(turn?.rounds.length) && activity?.phase === 'done';
    const live = activity && !persistedProcess && row.message.turnId === activity.turnId && activity.phase !== 'disposed' ? activity : undefined;
    // Internal rounds never become public text, including legacy user turns.
    const eligible = Boolean(live) || turn?.publicUpdates !== undefined;
    const updates = turn?.publicUpdates !== undefined ? turn.publicUpdates
      : live ? (live.segments ?? []).flatMap(segment => segment.kind === 'text' ? [segment] : []) : [];
    const first = row.message.turnId && !narrated.has(row.message.turnId);
    if (first) narrated.add(row.message.turnId!);
    return { ...row, processRounds, ...(turn ? { processTurn: turn } : {}), ...(live ? { activity: live } : {}),
      // Raw public updates stay available to the process view even when narration leaves the reading column (ADR87 D6).
      processUpdates: updates,
      narration: eligible && first ? botNarration(updates, row.message.content) : [] };
  });
}
