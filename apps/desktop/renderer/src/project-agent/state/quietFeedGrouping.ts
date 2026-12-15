import {
  compareQuietFeedSortKeys,
  type QuietTimelineItem as Item,
  type LiveWaitItem,
  type QuietFeedPage,
} from '@peer-agent/protocol';
import type { BotConversationViewRow as Row } from './botReplyContinuity';

export function mergeQuietFeedPages(existing: readonly Item[], incoming: readonly Item[]) {
  const map = new Map(existing.map((i) => [i.id, i]));
  for (const item of incoming) map.set(item.id, item);
  return [...map.values()].sort((a, b) => compareQuietFeedSortKeys(a.sortKey, b.sortKey));
}

export function updateQuietFeed(
  current: QuietFeedPage | undefined,
  result: { quietFeedStatus?: string; quietFeed?: QuietFeedPage },
  older: boolean,
) {
  const page = result.quietFeed;
  if (!page || result.quietFeedStatus !== 'full') return current;
  const items = mergeQuietFeedPages(current?.items ?? [], page.items);
  return older ? { ...(current ?? { ...page, activeWaits: [], feedVersion: '' }), items } : { ...page, items };
}

export function quietText({ payload: p }: Item) {
  switch (p.kind) {
    case 'cross_bot_mail':
      return [p.peerBot.displayName, [p.subject, p.preview].filter(Boolean).join(' · ')];
    case 'worker_handoff':
      return [p.targetTitle, p.instructionPreview];
    case 'worker_delivery':
      return [p.executor.displayName, p.summary || p.outcome];
    case 'worker_status':
      return [p.executor.displayName, p.statusText || p.targetTitle];
    case 'coordination_event':
      return [p.title, p.detail];
    case 'event_wait_settled':
      return [p.title, p.outcomeSummary || p.finalStatus];
    case 'silent_turn':
      return [p.summary.stepsPreview.at(-1)?.label || p.summary.triggerKind];
  }
}
export function pickDigestIcons(items: readonly Item[]) {
  const icons = new Map<string, Item>();
  for (let i = items.length - 1; i >= 0 && icons.size < 3; i--) {
    const item = items[i]!,
      p = item.payload;
    const key =
      p.kind === 'worker_handoff'
        ? '0'
        : p.kind === 'cross_bot_mail'
          ? '1bot:' + p.peerBot.id
          : 'executor' in p
            ? '1executor:' + p.executor.id
            : p.kind === 'event_wait_settled'
              ? '2' + p.provider.id
              : null;
    if (key && !icons.has(key)) icons.set(key, item);
  }
  return icons.size
    ? [...icons].sort(([a], [b]) => Number(a[0]) - Number(b[0])).map(([, item]) => item)
    : items.slice(-1);
}
export function sliceExpandedDigestItems(items: readonly Item[], showMiddle: boolean) {
  return items.length > 30 && !showMiddle
    ? { head: items.slice(0, 3), hiddenCount: items.length - 23, tail: items.slice(-20) }
    : { head: items, hiddenCount: 0, tail: [] };
}
export type QuietTimelineSegment =
  | { type: 'quiet_single'; id: string; item: Item }
  | { type: 'quiet_lead_pair'; id: string; mail: Item; silentTurn: Item }
  | {
      type: 'quiet_digest';
      id: string;
      digestId: string;
      items: readonly Item[];
      icons: Item[];
      latestHeadline: string;
      isTail: boolean;
      activeWaits: LiveWaitItem[];
    }
  | { type: 'quiet_live_waits'; id: string; waits: LiveWaitItem[] }
  | { type: 'visible'; row: Row };

/** A late committed reply upgrades only its original, host-bound notification. */
export function withVerificationReplies(rows: readonly Row[], items: readonly Item[]): readonly Row[] {
  const replies = new Map(items.flatMap(({ payload: p }) => p.kind === 'worker_delivery' && p.verificationReceiptId
    && p.replyMessageId && p.outcome === 'failed' ? [[p.verificationReceiptId, p] as const] : []));
  if (!replies.size) return rows;
  return rows.map(row => {
    if (row.type !== 'message' || row.message.kind !== 'system_card') return row;
    const card = row.message.cards[0];
    const receipt = card?.matterVerification;
    const reply = card && replies.get(card.cardId);
    if (!receipt || receipt.replyMessageId || !reply || receipt.sessionId !== reply.sessionId || receipt.matterId !== reply.matterId) return row;
    return { ...row, message: { ...row.message, cards: [{ ...card, matterVerification: {
      ...receipt, replyMessageId: reply.replyMessageId, summary: reply.summary,
    } }] } };
  });
}

export function groupQuietTimeline({
  rows,
  quietItems,
  activeWaits,
}: {
  rows: readonly Row[];
  quietItems: readonly Item[];
  activeWaits: readonly LiveWaitItem[];
}): readonly QuietTimelineSegment[] {
  const receipts = new Set(rows.flatMap(row => row.type === 'message' && row.message.kind === 'system_card'
    ? row.message.cards.flatMap(({ matterVerification: r }) => r?.replyMessageId ? [JSON.stringify([r.matterId, r.sessionId, r.replyMessageId])] : []) : []));
  const items = mergeQuietFeedPages([], quietItems).filter(({ payload: p }) => p.kind !== 'worker_delivery'
    || !p.replyMessageId || !receipts.has(JSON.stringify([p.matterId, p.sessionId, p.replyMessageId])));
  const waits = activeWaits.filter((w) => w.status === 'armed');
  const out: QuietTimelineSegment[] = [];
  let cursor = 0;
  function flush(end: number, isTail = false) {
    // A review reply is a navigation destination even between two busy digests.
    for (let i = cursor; i < end; i++) {
      const item = items[i]!;
      if (item.payload.kind !== 'worker_delivery' || (!item.payload.reviewPhase && !item.payload.replyMessageId)) continue;
      digest(i, false);
      out.push({ type: 'quiet_single', id: item.id, item });
      cursor = i + 1;
    }
    digest(end, isTail);
  }
  function digest(end: number, isTail: boolean) {
    const mail = items[cursor],
      turn = items[cursor + 1];
    if (
      end - cursor >= 2 &&
      mail?.payload.kind === 'cross_bot_mail' &&
      mail.payload.direction === 'inbound' &&
      turn?.payload.kind === 'silent_turn' &&
      (turn.payload.summary.triggerKind === 'bot_bus_mail' ||
        (turn.payload.causalMailId &&
          [mail.payload.messageId, mail.payload.deliveryId].includes(turn.payload.causalMailId)))
    ) {
      out.push({ type: 'quiet_lead_pair', id: 'lead:' + mail.id, mail, silentTurn: turn });
      cursor += 2;
    }
    const run = items.slice(cursor, end);
    cursor = end;
    const first = run[0];
    if (first && run.length > 1) {
      const id = 'digest:' + first.id;
      out.push({
        type: 'quiet_digest',
        id,
        digestId: id,
        items: run,
        icons: pickDigestIcons(run),
        latestHeadline: quietText(run.at(-1)!).filter(Boolean).join(' · '),
        isTail,
        activeWaits: isTail ? waits : [],
      });
      return;
    }
    if (first) out.push({ type: 'quiet_single', id: first.id, item: first });
    if (isTail && waits.length) out.push({ type: 'quiet_live_waits', id: 'live-waits:tail', waits });
  }
  // Keep separators attached to their following message and continuous replies atomic.
  let start = 0;
  rows.forEach((row, index) => {
    if (row.type === 'separator') return;
    const msg = row.type === 'reply' ? (row.messages.at(-1) ?? row.message) : row.message;
    const time = Date.parse(msg?.createdAt ?? row.activity?.startedAt ?? '');
    let end = cursor;
    while (end < items.length) {
      const key = items[end]!.sortKey;
      if (!(
        key.occurredAtMs < time ||
        (key.occurredAtMs === time && key.sourceRank < (msg?.kind === 'user_input' ? 5 : 90))
      ))
        break;
      end++;
    }
    flush(end);
    while (start <= index) out.push({ type: 'visible', row: rows[start++]! });
  });
  while (start < rows.length) out.push({ type: 'visible', row: rows[start++]! });
  flush(items.length, true);
  return out;
}

export function quietDuration(ms: number, i18n: import('@peer-agent/i18n').I18nRuntime) {
  if (!ms) return i18n.t('projectAgent.quiet.handled');
  const s = Math.floor(ms / 1000);
  const time = !s ? '<1s' : s < 60 ? s + 's' : Math.floor(s / 60) + 'm ' + (s % 60) + 's';
  return i18n.t('projectAgent.quiet.worked', { time });
}
