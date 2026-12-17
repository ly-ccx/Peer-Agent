import type {
  MatterProjectionV2 as Matter,
  ReadProjectionV1Response as Snapshot,
  TurnAttemptProjection as Attempt,
} from '@peer-agent/protocol';
import type { BotChatCard } from './botConversationState';
import { replyRowRunning, type BotConversationViewRow } from './botReplyContinuity.ts';

const SELF_RENDERING_CARD_KINDS = new Set([
  'familiarize',
  'agent_stopped',
  'agent_unavailable',
  'plan_approval',
  'approval',
]);

export function isRenderableBotCard(card: BotChatCard): boolean {
  if (card.handoff?.status === 'closed_external') {
    return false;
  }
  if (card.kind === 'question' && card.resolvedState === 'resolved' && card.handoff?.status !== 'published_branch') {
    return false;
  }
  if (
    card.matterVerification
    || card.matterRunFailure
    || card.matterCandidateReview
    || card.matterDelivery
    || card.handoff
    || card.completionReview
  ) {
    return true;
  }
  if (card.kind === 'decision_gate') {
    const payload = card.actions?.find(a => a.id === 'open_matter')?.payload;
    return typeof payload?.matterId === 'string'
      && payload.matterId.length > 0
      && typeof payload?.gateId === 'string'
      && payload.gateId.length > 0;
  }
  if (SELF_RENDERING_CARD_KINDS.has(card.kind)) return true;
  if (card.content.trim().length > 0) return true;
  return Boolean(card.actions?.length);
}

export function isEmptySystemCardRow(row: BotConversationViewRow): boolean {
  if (row.type !== 'message' || row.message.kind !== 'system_card') return false;
  if (row.activity || row.processRounds?.length || row.narration?.length) return false;
  if (row.message.content.trim().length > 0) return false;
  return !row.message.cards.some(isRenderableBotCard);
}

function stripInputPrefix(id: string): string {
  return id.startsWith('input-') ? id.slice('input-'.length) : id;
}

export function userRowAttemptKeys(row: BotConversationViewRow): readonly string[] {
  if (row.type !== 'message' || row.message.kind !== 'user_input') return [];
  const keys = new Set<string>();
  const { id, inputId } = row.message;
  if (id) {
    keys.add(id);
    const bare = stripInputPrefix(id);
    if (bare !== id) keys.add(bare);
  }
  if (inputId) {
    keys.add(inputId);
    keys.add(`input-${inputId}`);
  }
  return [...keys];
}

export function attemptAnchorKeys(attempt: Pick<Attempt, 'inputId' | 'messageId'>): readonly string[] {
  const keys = new Set<string>();
  if (attempt.inputId) {
    keys.add(attempt.inputId);
    const bare = stripInputPrefix(attempt.inputId);
    keys.add(bare);
    keys.add(`input-${bare}`);
  }
  if (attempt.messageId) {
    keys.add(attempt.messageId);
  }
  return [...keys];
}

export function activeFailedAttempts(snapshot: Snapshot | undefined): readonly Attempt[] {
  return snapshot?.attempts.filter(
    a => !a.supersededByAttemptId
      && !a.attemptId.startsWith('archive:')
      && (a.state === 'failed' || a.state === 'effect_unknown'),
  ) ?? [];
}

/**
 * Anchor active failure attempts strictly under their corresponding `user_input` row
 * in the currently loaded message window. Never dump unmatched older failures from
 * unloaded history pages below the latest chat reply.
 */
export function partitionAnchoredAttempts(
  rows: readonly BotConversationViewRow[],
  attempts: readonly Attempt[],
): {
  readonly byRowId: ReadonlyMap<string, readonly Attempt[]>;
  readonly unmatchedEmptyThread: readonly Attempt[];
  readonly anchoredAttemptIds: ReadonlySet<string>;
  readonly anchoredInputKeys: ReadonlySet<string>;
} {
  const keyToRowId = new Map<string, string>();
  const rowKeys = new Map<string, readonly string[]>();
  const userRowOrder = new Map<string, number>();
  let userRowIndex = 0;
  for (const row of rows) {
    if (row.type !== 'message' || row.message.kind !== 'user_input') continue;
    userRowOrder.set(row.message.id, userRowIndex++);
    const keys = userRowAttemptKeys(row);
    rowKeys.set(row.message.id, keys);
    for (const key of keys) keyToRowId.set(key, row.message.id);
  }
  const latestUserIndex = userRowIndex - 1;
  const byRowId = new Map<string, Attempt[]>();
  const unmatchedEmptyThread: Attempt[] = [];
  const anchoredAttemptIds = new Set<string>();
  const anchoredInputKeys = new Set<string>();

  for (const attempt of attempts) {
    const keys = attemptAnchorKeys(attempt);
    let matchedRowId: string | undefined;
    for (const key of keys) {
      const hit = keyToRowId.get(key);
      if (hit) {
        matchedRowId = hit;
        break;
      }
    }
    if (matchedRowId) {
      const order = userRowOrder.get(matchedRowId) ?? latestUserIndex;
      if (order < latestUserIndex && !attempt.retryable && attempt.state !== 'effect_unknown') {
        continue;
      }
      const list = byRowId.get(matchedRowId) ?? [];
      list.push(attempt);
      byRowId.set(matchedRowId, list);
      anchoredAttemptIds.add(attempt.attemptId);
      for (const key of keys) anchoredInputKeys.add(key);
      for (const key of rowKeys.get(matchedRowId) ?? []) anchoredInputKeys.add(key);
    } else if (rows.length === 0 && (attempt.retryable || attempt.state === 'effect_unknown')) {
      unmatchedEmptyThread.push(attempt);
      anchoredAttemptIds.add(attempt.attemptId);
      for (const key of keys) anchoredInputKeys.add(key);
    }
  }
  return { byRowId, unmatchedEmptyThread, anchoredAttemptIds, anchoredInputKeys };
}

function messageAttemptId(meta: Record<string, unknown> | undefined): string | undefined {
  const value = meta?.attemptId;
  return typeof value === 'string' && value ? value : undefined;
}

/**
 * Natural chronological timeline filter (ADR 164 §5.4):
 * - NEVER strip `timeline.status === 'acked'` natural reply bubbles! Every acknowledged report
 *   remains permanently at its natural `timeline_outbox.seq` position as a standard `ContinuousReply`.
 * - Pre-filter empty / resolved `system_card` shells so zero empty rounded frames or orphan avatars render.
 * - Deduplicate legacy `matterVerification` / `matterCandidateReview` / `matterRunFailure` and superseded
 *   `agent_unavailable` rows that are already represented by a live anchored `<FailureCard>`.
 */
export function filterRowsForProjection(
  sourceRows: readonly BotConversationViewRow[],
  snapshot: Snapshot | undefined,
): readonly BotConversationViewRow[] {
  const nonEmptyRows = sourceRows.filter(row => !isEmptySystemCardRow(row));
  if (!snapshot) return nonEmptyRows;
  const attempts = activeFailedAttempts(snapshot);
  const { anchoredAttemptIds, anchoredInputKeys } = partitionAnchoredAttempts(nonEmptyRows, attempts);
  const allFailedKeys = new Set<string>(anchoredInputKeys);
  for (const attempt of attempts) {
    for (const key of attemptAnchorKeys(attempt)) allFailedKeys.add(key);
  }
  const allFailedAttemptIds = new Set<string>(anchoredAttemptIds);
  for (const attempt of attempts) allFailedAttemptIds.add(attempt.attemptId);

  return nonEmptyRows.filter(row => {
    if (row.type === 'reply') {
      if (row.activity || row.paragraphs.some(p => p.text.trim())) return true;
      const matchesAttempt = row.messages.some(m => {
        const attemptId = messageAttemptId(m.meta as Record<string, unknown>);
        return Boolean(attemptId && allFailedAttemptIds.has(attemptId));
      });
      if (matchesAttempt) return false;
      return !row.replyTo.some(id => allFailedKeys.has(id) || allFailedKeys.has(stripInputPrefix(id)));
    }
    if (row.type !== 'message') return true;
    if (row.message.cards.some(c => c.matterVerification || c.matterCandidateReview || c.matterRunFailure)) {
      return false;
    }
    if (row.message.kind === 'system_card' && row.message.cards.some(c => c.kind === 'agent_unavailable')) {
      const attemptId = messageAttemptId(row.message.meta as Record<string, unknown>);
      if (attemptId && allFailedAttemptIds.has(attemptId)) return false;
      if (row.message.replyTo.some(id => allFailedKeys.has(id) || allFailedKeys.has(stripInputPrefix(id)))) {
        return false;
      }
    }
    return true;
  });
}

/**
 * ADR 164 §5.4 #2: `<Receipt>` renders ONLY as an unacked exception recovery card when no
 * natural reply bubble has entered the main chat timeline yet. Once `timeline.status === 'acked'`,
 * the natural `ContinuousReply` owns display and `<Receipt>` exits immediately.
 */
export function isUnackedExceptionMatter(m: Matter): boolean {
  if (!m.resultId || m.finalization.status === 'no_reply') return false;
  if (m.timeline.status === 'acked') return false;
  if (m.finalization.status === 'superseded') return false;
  if (m.presentation?.phase === 'cancelled') return false;
  if (
    m.finalization.status === 'failed'
    || m.finalization.status === 'unknown'
    || m.timeline.status === 'dead_letter'
    || m.timeline.status === 'unknown'
  ) {
    return true;
  }
  return m.executionOutcome === 'unknown' && m.presentation?.phase !== 'done';
}

function rowPrimaryId(row: BotConversationViewRow): string {
  if (row.type === 'separator') return row.id;
  if (row.type === 'reply') return row.id;
  return row.message.id;
}

function rowMessageIds(row: BotConversationViewRow): readonly string[] {
  if (row.type === 'separator') return [];
  if (row.type === 'reply') return row.messages.map(m => m.id);
  return [row.message.id];
}

function rowReferencedMatterIds(row: BotConversationViewRow): readonly string[] {
  const ids = new Set<string>();
  const inspect = (meta: Record<string, unknown> | undefined) => {
    const mid = meta?.matterId;
    if (typeof mid === 'string' && mid) ids.add(mid);
  };
  if (row.type === 'reply') {
    for (const m of row.messages) inspect(m.meta as Record<string, unknown>);
  } else if (row.type === 'message') {
    inspect(row.message.meta as Record<string, unknown>);
    for (const c of row.message.cards) {
      if (c.matterDelivery?.matterId) ids.add(c.matterDelivery.matterId);
    }
  }
  return [...ids];
}

/**
 * Find the starting row index of an active live foreground turn at the tail of `rows`
 * (e.g. a currently streaming/thinking reply and its initiating `user_input`), so an
 * unanchored exception `<Receipt>` is never pinned underneath a live streaming reply
 * or newer user question (ADR 164 §5.4 #2 & #3).
 */
function findLiveForegroundTailStart(rows: readonly BotConversationViewRow[]): number | null {
  if (rows.length === 0) return null;
  let tailStart: number | null = null;
  for (let i = rows.length - 1; i >= 0; i -= 1) {
    const row = rows[i];
    if (row.type === 'reply' && replyRowRunning(row)) {
      tailStart = i;
      continue;
    }
    if (row.type === 'message' && row.message.kind === 'user_input') {
      if (tailStart !== null || i === rows.length - 1) {
        tailStart = i;
      }
      break;
    }
    if (tailStart !== null) break;
  }
  return tailStart;
}

/**
 * Partition unacked exception `<Receipt>` items into chronological slots:
 * - `afterRowId`: anchored immediately after a matching message/reply row (or before the live foreground tail);
 * - `beforeFirstRow`: when a live foreground turn starts at row 0;
 * - `trailing`: only when no live foreground turn is active at the tail (e.g. empty or idle thread).
 * Never emits any `acked` Matter.
 */
export function partitionAnchoredExceptionReceipts(
  rows: readonly BotConversationViewRow[],
  snapshot: Snapshot | undefined,
  matterOriginAnchors?: ReadonlyMap<string, string>,
): {
  readonly afterRowId: ReadonlyMap<string, readonly Matter[]>;
  readonly beforeFirstRow: readonly Matter[];
  readonly trailing: readonly Matter[];
} {
  const afterRowId = new Map<string, Matter[]>();
  const beforeFirstRow: Matter[] = [];
  const trailing: Matter[] = [];
  if (!snapshot) return { afterRowId, beforeFirstRow, trailing };

  const exceptions = snapshot.items.filter(isUnackedExceptionMatter);
  if (exceptions.length === 0) return { afterRowId, beforeFirstRow, trailing };

  const messageIdToRowId = new Map<string, string>();
  const matterIdToRowId = new Map<string, string>();
  for (const row of rows) {
    const primary = rowPrimaryId(row);
    for (const id of rowMessageIds(row)) {
      messageIdToRowId.set(id, primary);
    }
    for (const mid of rowReferencedMatterIds(row)) {
      matterIdToRowId.set(mid, primary);
    }
  }

  const liveTailStart = findLiveForegroundTailStart(rows);
  const preLiveRowId = liveTailStart !== null && liveTailStart > 0
    ? rowPrimaryId(rows[liveTailStart - 1])
    : null;

  for (const item of exceptions) {
    const explicitMsgAnchor = item.timeline.messageId
      ? messageIdToRowId.get(item.timeline.messageId)
      : undefined;
    const originMsgId = matterOriginAnchors?.get(item.matterId);
    const originRowAnchor = originMsgId ? messageIdToRowId.get(originMsgId) : undefined;
    const matchedRowId = explicitMsgAnchor ?? matterIdToRowId.get(item.matterId) ?? originRowAnchor;

    if (matchedRowId) {
      const list = afterRowId.get(matchedRowId) ?? [];
      list.push(item);
      afterRowId.set(matchedRowId, list);
    } else if (liveTailStart !== null) {
      if (preLiveRowId) {
        const list = afterRowId.get(preLiveRowId) ?? [];
        list.push(item);
        afterRowId.set(preLiveRowId, list);
      } else {
        beforeFirstRow.push(item);
      }
    } else {
      trailing.push(item);
    }
  }

  return { afterRowId, beforeFirstRow, trailing };
}
