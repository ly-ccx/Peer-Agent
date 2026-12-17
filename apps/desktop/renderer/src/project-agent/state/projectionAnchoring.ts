import type {
  MatterProjectionV2 as Matter,
  QuietRailProjection,
  ReadProjectionV1Response as Snapshot,
  TurnAttemptProjection as Attempt,
} from '@peer-agent/protocol';
import { isActivityRunning } from './botActivityState.ts';
import type { BotChatCard, BotChatMessage } from './botConversationState';
import type { BotConversationViewRow } from './botReplyContinuity';
import { conversationRowKey } from './conversationWindow.ts';
import { formatDeterministicGateFact } from './drawerState.ts';
import { groupQuietTimeline } from './quietFeedGrouping.ts';

const SELF_RENDERING_CARD_KINDS = new Set([
  'familiarize',
  'agent_stopped',
  'agent_unavailable',
  'plan_approval',
  'approval',
]);

export function isRenderableBotCard(card: BotChatCard): boolean {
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
    a => !a.supersededByAttemptId && (a.state === 'failed' || a.state === 'effect_unknown'),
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
  for (const row of rows) {
    if (row.type !== 'message' || row.message.kind !== 'user_input') continue;
    const keys = userRowAttemptKeys(row);
    rowKeys.set(row.message.id, keys);
    for (const key of keys) keyToRowId.set(key, row.message.id);
  }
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

const MIN_EPOCH_MS = 1_000_000_000_000;

function rowMessages(row: BotConversationViewRow): readonly BotChatMessage[] {
  if (row.type === 'message') return [row.message];
  if (row.type === 'reply') {
    if (!row.message) return row.messages;
    return row.messages.some(m => m.id === row.message!.id)
      ? row.messages
      : [...row.messages, row.message];
  }
  return [];
}

function rowMessageIds(row: BotConversationViewRow): readonly string[] {
  if (row.type === 'message') return [row.message.id];
  if (row.type === 'reply') {
    const ids = new Set<string>();
    if (row.message?.id) ids.add(row.message.id);
    for (const m of row.messages) ids.add(m.id);
    for (const alias of row.aliases) ids.add(alias);
    return [...ids];
  }
  return [];
}

function rowTimestampMs(row: BotConversationViewRow): number | undefined {
  const timestamps = rowMessages(row)
    .map(m => Date.parse(m.createdAt))
    .filter(Number.isFinite);
  return timestamps.length > 0 ? Math.max(...timestamps) : undefined;
}

function isUserInputRow(row: BotConversationViewRow): row is Extract<BotConversationViewRow, { type: 'message' }> {
  return row.type === 'message' && row.message.kind === 'user_input';
}

function isRunningReplyRow(row: BotConversationViewRow): boolean {
  return row.type === 'reply' && isActivityRunning(row.activity ?? null);
}

function isSettledReplyRow(row: BotConversationViewRow): boolean {
  if (row.type === 'reply') return !isActivityRunning(row.activity ?? null);
  return row.type === 'message' && row.message.kind === 'agent_reply';
}

/**
 * Index where an active trailing turn begins (either a live streaming/thinking reply
 * with its prompting user message(s), or a newer unanswered user message after an
 * earlier settled reply). Unmatched older receipts must never render below this boundary.
 */
function trailingActiveTurnStartIndex(rows: readonly BotConversationViewRow[]): number {
  let lastNonSep = rows.length - 1;
  while (lastNonSep >= 0 && rows[lastNonSep]?.type === 'separator') lastNonSep -= 1;
  if (lastNonSep < 0) return rows.length;

  const tail = rows[lastNonSep]!;
  if (isRunningReplyRow(tail)) {
    let start = lastNonSep;
    let cursor = start - 1;
    while (cursor >= 0) {
      const candidate = rows[cursor]!;
      if (candidate.type === 'separator') { cursor -= 1; continue; }
      if (isUserInputRow(candidate)) {
        start = cursor;
        cursor -= 1;
        continue;
      }
      break;
    }
    return start;
  }

  if (isUserInputRow(tail)) {
    let start = lastNonSep;
    let cursor = start - 1;
    while (cursor >= 0) {
      const candidate = rows[cursor]!;
      if (candidate.type === 'separator') { cursor -= 1; continue; }
      if (isUserInputRow(candidate)) {
        start = cursor;
        cursor -= 1;
        continue;
      }
      break;
    }
    if (rows.slice(0, start).some(isSettledReplyRow)) return start;
  }

  return rows.length;
}

function cardMatterIds(card: BotChatCard): readonly string[] {
  const ids: string[] = [];
  if (card.matterDelivery?.matterId) ids.push(card.matterDelivery.matterId);
  if (card.matterVerification?.matterId) ids.push(card.matterVerification.matterId);
  if (card.matterCandidateReview?.matterId) ids.push(card.matterCandidateReview.matterId);
  if (card.matterRunFailure?.matterId) ids.push(card.matterRunFailure.matterId);
  if (card.kind === 'decision_gate') {
    const matterId = card.actions?.find(a => a.id === 'open_matter')?.payload?.matterId;
    if (typeof matterId === 'string' && matterId) ids.push(matterId);
  }
  return ids;
}

function hasExplicitRecoveryAction(item: Matter, snapshot: Snapshot): boolean {
  if (!item.actionIds.length) return false;
  const ids = new Set(item.actionIds);
  return snapshot.actions.some(
    a => ids.has(a.actionId) && (a.kind === 'reconcile' || a.kind === 'retry_finalization'),
  );
}

function isUnackedAbnormalReceipt(item: Matter): boolean {
  if (!item.resultId || item.finalization.status === 'no_reply') return false;
  if (item.timeline.status === 'acked') return false;
  const timelineStatus = item.timeline.status as string;
  return (
    item.finalization.status === 'failed'
    || item.finalization.status === 'unknown'
    || timelineStatus === 'dead_letter'
    || timelineStatus === 'unknown'
    || timelineStatus === 'failed'
  );
}

export function filterRowsForProjection(
  sourceRows: readonly BotConversationViewRow[],
  snapshot: Snapshot | undefined,
): readonly BotConversationViewRow[] {
  const nonEmptyRows = sourceRows.filter(row => !isEmptySystemCardRow(row));
  if (!snapshot) return nonEmptyRows;
  // Never delete acknowledged main-chat replies: they stay in their real chronological
  // position rendered by ReplyBubble/ContinuousReply with full Markdown and inline work rows.
  // Only drop empty placeholders for `no_reply` matters.
  const noReplyMessageIds = new Set(
    snapshot.items.flatMap(m =>
      m.timeline.messageId && m.finalization.status === 'no_reply'
        ? [m.timeline.messageId]
        : [],
    ),
  );
  const attempts = activeFailedAttempts(snapshot);
  const { anchoredAttemptIds, anchoredInputKeys } = partitionAnchoredAttempts(nonEmptyRows, attempts);
  // Also collect all active failed input keys so in-window legacy agent_unavailable rows
  // never duplicate a live FailureCard.
  const allFailedKeys = new Set<string>(anchoredInputKeys);
  for (const attempt of attempts) {
    for (const key of attemptAnchorKeys(attempt)) allFailedKeys.add(key);
  }
  const allFailedAttemptIds = new Set<string>(anchoredAttemptIds);
  for (const attempt of attempts) allFailedAttemptIds.add(attempt.attemptId);

  return nonEmptyRows.filter(row => {
    if (row.type === 'reply') {
      // Never replace an unrelated turn, running work, or any nonempty response.
      if (row.activity || row.paragraphs.some(p => p.text.trim())) return true;
      if (row.messages.length && row.messages.every(m => noReplyMessageIds.has(m.id))) return false;
      const matchesAttempt = row.messages.some(m => {
        const attemptId = messageAttemptId(m.meta as Record<string, unknown>);
        return Boolean(attemptId && allFailedAttemptIds.has(attemptId));
      });
      if (matchesAttempt) return false;
      return !row.replyTo.some(id => allFailedKeys.has(id) || allFailedKeys.has(stripInputPrefix(id)));
    }
    if (row.type !== 'message') return true;
    const hasMessageProse = row.message.content.trim().length > 0;
    if (
      noReplyMessageIds.has(row.message.id)
      && !hasMessageProse
      && !row.activity
      && !row.processRounds?.length
      && !row.narration?.length
    ) {
      return false;
    }
    if (
      row.message.kind === 'system_card'
      && !hasMessageProse
      && !row.activity
      && !row.narration?.length
      && row.message.cards.some(c => c.matterVerification || c.matterCandidateReview || c.matterRunFailure)
    ) {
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

export interface AnchoredReceiptEntry {
  readonly item: Matter;
  /** When anchored directly under its own already-rendered acked reply, do not repeat the reply body. */
  readonly suppressSummary: boolean;
}

export interface AnchoredReceipts {
  readonly byRowKey: ReadonlyMap<string, readonly AnchoredReceiptEntry[]>;
  readonly bottom: readonly Matter[];
}

/**
 * Partition matter receipts strictly by chronological ownership:
 * - Acked reports stay in the real chat timeline (`ReplyBubble`/`ContinuousReply`); never pull them to bottom.
 *   Only if an in-window acked matter still has an explicit `reconcile`/`retry_finalization` action,
 *   anchor a compact recovery Receipt right under its `timeline.messageId` row.
 * - Un-acked abnormal terminal states (`finalization: failed|unknown`, `timeline: dead_letter|unknown`)
 *   anchor in-place under their related message/timestamp when possible, and NEVER render below a newer
 *   user turn or live streaming thinking bubble.
 */
export function partitionAnchoredReceipts(
  rows: readonly BotConversationViewRow[],
  snapshot: Snapshot | undefined,
): AnchoredReceipts {
  const byRowKey = new Map<string, AnchoredReceiptEntry[]>();
  const bottom: Matter[] = [];
  if (!snapshot) return { byRowKey, bottom };

  const pushAnchored = (rowKey: string, entry: AnchoredReceiptEntry) => {
    const list = byRowKey.get(rowKey) ?? [];
    list.push(entry);
    byRowKey.set(rowKey, list);
  };

  const trailingTurnStart = trailingActiveTurnStartIndex(rows);
  const hasRunningReply = rows.some(isRunningReplyRow);
  const messageIdToRowKey = new Map<string, string>();
  const runIdToRowKey = new Map<string, string>();
  const matterIdToRowKey = new Map<string, string>();
  const rowTimestamps: Array<{ readonly index: number; readonly rowKey: string; readonly ts: number }> = [];

  for (let i = 0; i < rows.length; i += 1) {
    const row = rows[i]!;
    if (row.type === 'separator') continue;
    const rowKey = conversationRowKey(row);
    for (const id of rowMessageIds(row)) messageIdToRowKey.set(id, rowKey);
    const ts = rowTimestampMs(row);
    if (ts !== undefined) rowTimestamps.push({ index: i, rowKey, ts });
    if (i < trailingTurnStart) {
      for (const msg of rowMessages(row)) {
        for (const sourceId of msg.sources) runIdToRowKey.set(sourceId, rowKey);
        for (const card of msg.cards) {
          for (const matterId of cardMatterIds(card)) matterIdToRowKey.set(matterId, rowKey);
        }
      }
    }
  }

  let lastSettledRowKey: string | undefined;
  for (let i = trailingTurnStart - 1; i >= 0; i -= 1) {
    const row = rows[i]!;
    if (row.type !== 'separator') {
      lastSettledRowKey = conversationRowKey(row);
      break;
    }
  }

  const railSortKeyByResultId = new Map<string, number>();
  for (const event of snapshot.rail) {
    if (event.resultId && !railSortKeyByResultId.has(event.resultId)) {
      railSortKeyByResultId.set(event.resultId, event.sortKey);
    }
  }

  const firstTimestamp = rowTimestamps.length > 0 ? Math.min(...rowTimestamps.map(r => r.ts)) : undefined;

  for (const item of snapshot.items) {
    if (!item.resultId || item.finalization.status === 'no_reply') continue;

    if (item.timeline.status === 'acked') {
      if (hasExplicitRecoveryAction(item, snapshot) && item.timeline.messageId) {
        const anchorKey = messageIdToRowKey.get(item.timeline.messageId);
        if (anchorKey) pushAnchored(anchorKey, { item, suppressSummary: true });
      }
      continue;
    }

    if (!isUnackedAbnormalReceipt(item)) continue;

    // 1. Prefer explicit message/reply/run/matter anchor within the loaded window.
    const directKey =
      (item.timeline.messageId ? messageIdToRowKey.get(item.timeline.messageId) : undefined)
      ?? (item.finalization.replyRef ? messageIdToRowKey.get(item.finalization.replyRef) : undefined)
      ?? (item.runId ? runIdToRowKey.get(item.runId) : undefined)
      ?? matterIdToRowKey.get(item.matterId);
    if (directKey) {
      pushAnchored(directKey, { item, suppressSummary: false });
      continue;
    }

    // 2. Use real epoch sortKey from rail when available to maintain chronological placement.
    const railSortKey = railSortKeyByResultId.get(item.resultId);
    if (railSortKey !== undefined && railSortKey >= MIN_EPOCH_MS && firstTimestamp !== undefined) {
      if (railSortKey < firstTimestamp) {
        // Older than the loaded conversation window: ProjectionBar / WorkPanel surface it.
        continue;
      }
      let chronologicalAnchor: { readonly index: number; readonly rowKey: string } | undefined;
      for (const entry of rowTimestamps) {
        if (entry.index < trailingTurnStart && entry.ts <= railSortKey) {
          chronologicalAnchor = entry;
        }
      }
      const hasNewerNonRunningRow = rowTimestamps.some(
        entry => entry.ts > railSortKey && !isRunningReplyRow(rows[entry.index]!),
      );
      if (chronologicalAnchor && (hasNewerNonRunningRow || trailingTurnStart < rows.length)) {
        pushAnchored(chronologicalAnchor.rowKey, { item, suppressSummary: false });
        continue;
      }
      if (!hasRunningReply && !hasNewerNonRunningRow && trailingTurnStart === rows.length) {
        bottom.push(item);
        continue;
      }
      if (lastSettledRowKey) {
        pushAnchored(lastSettledRowKey, { item, suppressSummary: false });
      }
      continue;
    }

    // 3. Fallback without explicit anchor or epoch timestamp: never render below a newer user turn
    // or live streaming thinking bubble.
    if (trailingTurnStart < rows.length) {
      if (lastSettledRowKey) pushAnchored(lastSettledRowKey, { item, suppressSummary: false });
      continue;
    }
    if (!hasRunningReply) {
      bottom.push(item);
    }
  }

  return { byRowKey, bottom };
}

/**
 * Only show Receipt cards at the bottom of main chat for unmatched un-acked abnormal
 * terminal states when no newer user turn or active streaming reply follows them.
 * Acked reports remain in their chronological timeline position and never pile up at bottom.
 */
export function selectBottomReceipts(
  snapshot: Snapshot | undefined,
  sourceRows: readonly BotConversationViewRow[],
): readonly Matter[] {
  return partitionAnchoredReceipts(sourceRows, snapshot).bottom;
}

export interface PartitionedQuietRail {
  readonly foldedByRowKey: ReadonlyMap<string, readonly QuietRailProjection[]>;
  readonly unfolded: readonly QuietRailProjection[];
}

/**
 * Anchor folded quiet rail events directly under the timeline reply row they folded into.
 * Folded events whose target message scrolled off the loaded page are hidden instead of
 * sticking to the bottom of the chat; only truly unfolded/live quiet events remain in the bottom rail.
 */
export function partitionQuietRail(
  rows: readonly BotConversationViewRow[],
  snapshot: Snapshot | undefined,
): PartitionedQuietRail {
  const foldedByRowKey = new Map<string, QuietRailProjection[]>();
  const unfolded: QuietRailProjection[] = [];
  if (!snapshot) return { foldedByRowKey, unfolded };

  const messageIdToRowKey = new Map<string, string>();
  for (const row of rows) {
    if (row.type === 'separator') continue;
    const rowKey = conversationRowKey(row);
    for (const id of rowMessageIds(row)) messageIdToRowKey.set(id, rowKey);
  }

  const { ordered, folded } = groupQuietTimeline(snapshot);
  for (const event of ordered) {
    if (folded.has(event)) {
      const targetRowKey = event.foldedIntoMessageId
        ? messageIdToRowKey.get(event.foldedIntoMessageId)
        : undefined;
      if (targetRowKey) {
        const list = foldedByRowKey.get(targetRowKey) ?? [];
        list.push(event);
        foldedByRowKey.set(targetRowKey, list);
      }
      continue;
    }
    unfolded.push(event);
  }

  return { foldedByRowKey, unfolded };
}

function stripMatterDisplayPrefix(text: string): string {
  const trimmed = text.trim();
  if (!/^#\d+(?:\s|$)/.test(trimmed)) return trimmed;
  const sep = trimmed.lastIndexOf(' · ');
  if (sep !== -1) {
    const suffix = trimmed.slice(sep + ' · '.length).trim();
    if (suffix) return suffix;
  }
  return trimmed.replace(/^#\d+\s*/, '').trim() || trimmed;
}

type StatusVerificationInput = {
  readonly l1: Matter['verification']['l1'];
  readonly reasonCodes: readonly string[];
};

export function projectionStatusTone(
  item: Pick<Matter, 'semanticCode'> & { readonly verification?: StatusVerificationInput },
): 'warn' | 'danger' | undefined {
  if (
    item.verification?.l1 === 'blocked'
    && (item.semanticCode === 'verification_failed_delivered' || item.semanticCode === 'verification_blocked')
  ) {
    const code = item.verification.reasonCodes[0];
    return code === 'invalid_report' ? 'danger' : 'warn';
  }
  return undefined;
}

export function projectionStatusLabel(
  item: Pick<Matter, 'semanticCode' | 'display'> & { readonly verification?: StatusVerificationInput },
  locale: 'zh' | 'en',
): string {
  const isZh = locale === 'zh';
  if (item.semanticCode === 'verification_failed_delivered' || item.semanticCode === 'verification_blocked') {
    const delivered = item.semanticCode === 'verification_failed_delivered';
    if (item.verification?.l1 === 'blocked') {
      const code = item.verification.reasonCodes[0];
      if (code) {
        const fact = formatDeterministicGateFact(code, isZh);
        return delivered ? `${fact}${isZh ? '，已汇报' : ', delivered'}` : fact;
      }
      return stripMatterDisplayPrefix(item.display[locale]);
    }
    if (item.verification) {
      return delivered
        ? (isZh ? '核对未通过，已汇报' : 'Verification failed, delivered')
        : (isZh ? '核对未通过' : 'Verification blocked');
    }
    return stripMatterDisplayPrefix(item.display[locale]);
  }
  const labels: Record<string, readonly [string, string]> = {
    delivered: ['已交付', 'Delivered'],
    cancelled: ['已取消', 'Cancelled'],
    needs_you: ['需要拍板', 'Decision required'],
    waiting: ['等待中', 'Waiting'],
    pending: ['待处理', 'Pending'],
    in_progress: ['进行中', 'In progress'],
    run_failed: ['执行失败', 'Run failed'],
    interrupted: ['执行中断', 'Run interrupted'],
    reconcile: ['待对账', 'Reconciliation required'],
    delivery_failed: ['回执入轴失败', 'Receipt delivery failed'],
    superseded: ['已接替', 'Superseded'],
    finalization_failed: ['收尾暂不可用', 'Finalization unavailable'],
    verification_rejected: ['核对未通过', 'Verification rejected'],
    verification_unavailable: ['核验暂不可用', 'Verification unavailable'],
    no_reply: ['已完成，无需回复', 'Finished without reply'],
    delivery_pending: ['回执待送达', 'Receipt pending'],
    verification_pending: ['待核对', 'Awaiting verification'],
    verification_unknown: ['核对结果待确认', 'Verification unconfirmed'],
    verification_skipped: ['已跳过核对', 'Verification skipped'],
    verified: ['核对通过，待收尾', 'Verified, finalization pending'],
  };
  const pair = labels[item.semanticCode];
  if (pair) return pair[isZh ? 0 : 1];
  return stripMatterDisplayPrefix(item.display[locale]);
}
