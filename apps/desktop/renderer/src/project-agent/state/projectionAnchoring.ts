import type {
  MatterProjectionV2 as Matter,
  ReadProjectionV1Response as Snapshot,
  TurnAttemptProjection as Attempt,
} from '@peer-agent/protocol';
import type { BotChatCard } from './botConversationState';
import type { BotConversationViewRow } from './botReplyContinuity';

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

export function filterRowsForProjection(
  sourceRows: readonly BotConversationViewRow[],
  snapshot: Snapshot | undefined,
): readonly BotConversationViewRow[] {
  const nonEmptyRows = sourceRows.filter(row => !isEmptySystemCardRow(row));
  if (!snapshot) return nonEmptyRows;
  const replaced = new Set(
    snapshot.items.flatMap(m =>
      m.timeline.messageId && (m.timeline.status === 'acked' || m.finalization.status === 'no_reply')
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
      if (row.messages.length && row.messages.every(m => replaced.has(m.id))) return false;
      // Never replace an unrelated turn, running work, or a nonempty response.
      if (row.activity || row.paragraphs.some(p => p.text.trim())) return true;
      const matchesAttempt = row.messages.some(m => {
        const attemptId = messageAttemptId(m.meta as Record<string, unknown>);
        return Boolean(attemptId && allFailedAttemptIds.has(attemptId));
      });
      if (matchesAttempt) return false;
      return !row.replyTo.some(id => allFailedKeys.has(id) || allFailedKeys.has(stripInputPrefix(id)));
    }
    if (row.type !== 'message') return true;
    if (replaced.has(row.message.id)) return false;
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
 * Only show Receipt cards at the bottom of main chat for live actionable matters
 * (finalization failed / reconcile / pending action) or acked receipts whose anchor
 * is in the currently loaded page. Never pile up closed historical receipts.
 */
export function selectBottomReceipts(
  snapshot: Snapshot | undefined,
  sourceRows: readonly BotConversationViewRow[],
): readonly Matter[] {
  if (!snapshot) return [];
  const loadedMessageIds = new Set<string>();
  for (const row of sourceRows) {
    if (row.type === 'message') loadedMessageIds.add(row.message.id);
    else if (row.type === 'reply') {
      for (const m of row.messages) loadedMessageIds.add(m.id);
    }
  }
  return snapshot.items.filter(m => {
    if (!m.resultId || m.finalization.status === 'no_reply') return false;
    if (m.finalization.status === 'failed' || m.finalization.status === 'unknown') return true;
    if (m.timeline.status === 'acked') {
      if (m.actionIds.length > 0) return true;
      if (m.timeline.messageId && loadedMessageIds.has(m.timeline.messageId)) return true;
    }
    return false;
  });
}

export function projectionStatusLabel(
  item: Pick<Matter, 'semanticCode' | 'display'>,
  locale: 'zh' | 'en',
): string {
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
    verification_failed_delivered: ['核对未通过，已汇报', 'Verification failed, delivered'],
    verification_blocked: ['核对未通过', 'Verification blocked'],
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
  if (pair) return pair[locale === 'zh' ? 0 : 1];
  return item.display[locale];
}
