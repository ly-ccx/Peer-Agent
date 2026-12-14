import { parseQuietReply } from '@peer-agent/protocol';
import { stripHistoricalLocalRecordForDisplay } from '../../chat/state/historicalLocalRecord.ts';
import type { BotChatMessage, ConversationDisplayRow } from './botConversationState.ts';
import type { BotConversationViewRow, BotReplyRow } from './botReplyContinuity.ts';

export interface QuoteReplyEntry {
  readonly userMessage: BotChatMessage;
  readonly quoteExcerpt: string;
  readonly botFollowups: readonly BotChatMessage[];
}

export interface BotReplyThreadSummary {
  readonly targetMessageId: string;
  readonly targetMessage: BotChatMessage;
  readonly entries: readonly QuoteReplyEntry[];
  readonly count: number;
  readonly latestReply: BotChatMessage;
}

export interface BotReplyThreadIndex {
  readonly byTargetId: ReadonlyMap<string, BotReplyThreadSummary>;
  readonly canonicalIdOf: ReadonlyMap<string, string>;
  readonly targetMessages: ReadonlyMap<string, BotChatMessage>;
}

export type ReplyThreadIndexRow = ConversationDisplayRow | BotReplyRow | BotConversationViewRow;

function isPureQuietAgentReply(message: BotChatMessage): boolean {
  if (message.kind !== 'agent_reply') return false;
  if (parseQuietReply(message.content).isPureQuiet) return true;
  const cleaned = stripHistoricalLocalRecordForDisplay(message.content);
  return parseQuietReply(cleaned).isPureQuiet;
}

function isEligibleBotTarget(message: BotChatMessage | undefined): message is BotChatMessage {
  return Boolean(message && message.kind === 'agent_reply' && !isPureQuietAgentReply(message));
}

function isEligibleQuoteUserMessage(message: BotChatMessage): boolean {
  if (message.kind !== 'user_input') return false;
  if (message.pending === 'failed' || message.pending === 'rejected') return false;
  return Boolean(message.quoteRefs[0]?.trim());
}

function userAnchorKeys(message: BotChatMessage): readonly string[] {
  const keys = new Set<string>();
  if (message.id.trim()) keys.add(message.id.trim());
  if (message.inputId?.trim()) {
    const inputId = message.inputId.trim();
    keys.add(inputId);
    keys.add(`input-${inputId}`);
  }
  if (message.id.startsWith('input-')) {
    const raw = message.id.slice('input-'.length).trim();
    if (raw) keys.add(raw);
  }
  return [...keys];
}

/**
 * Pure reverse index from canonical bot reply messages to all user quote-replies
 * targeting them (plus each user quote's paired bot follow-up replies).
 */
export function indexBotReplyThreads(
  messages: readonly BotChatMessage[],
  rows?: readonly ReplyThreadIndexRow[],
): BotReplyThreadIndex {
  const canonicalIdOf = new Map<string, string>();
  const targetMessages = new Map<string, BotChatMessage>();
  const turnReplyTo = new Map<string, readonly string[]>();
  const messageOrder = new Map<string, number>();

  for (let index = 0; index < messages.length; index += 1) {
    const message = messages[index]!;
    if (!messageOrder.has(message.id)) messageOrder.set(message.id, index);
    if (message.kind === 'agent_turn' && message.replyTo.length > 0) {
      turnReplyTo.set(message.id, message.replyTo);
    }
    if (isEligibleBotTarget(message)) {
      canonicalIdOf.set(message.id, message.id);
      targetMessages.set(message.id, message);
      if (message.turnId && !canonicalIdOf.has(message.turnId)) {
        canonicalIdOf.set(message.turnId, message.id);
      }
    }
  }

  if (rows) {
    for (const row of rows) {
      if (row.type === 'reply') {
        const canonicalMsg = isEligibleBotTarget(row.message)
          ? row.message
          : [...row.messages].reverse().find(isEligibleBotTarget);
        if (!canonicalMsg) continue;
        const canonicalId = canonicalMsg.id;
        targetMessages.set(canonicalId, canonicalMsg);
        canonicalIdOf.set(canonicalId, canonicalId);
        if (row.id) canonicalIdOf.set(row.id, canonicalId);
        for (const alias of row.aliases) {
          if (alias) canonicalIdOf.set(alias, canonicalId);
        }
        for (const entry of row.messages) {
          if (entry.id) canonicalIdOf.set(entry.id, canonicalId);
        }
        for (const paragraph of row.paragraphs) {
          if (paragraph.id) canonicalIdOf.set(paragraph.id, canonicalId);
        }
      } else if (row.type === 'message' && isEligibleBotTarget(row.message)) {
        const canonicalId = canonicalIdOf.get(row.message.id) ?? row.message.id;
        canonicalIdOf.set(row.message.id, canonicalId);
        if (!targetMessages.has(canonicalId)) {
          targetMessages.set(canonicalId, row.message);
        }
      }
    }
  }

  const followupsByAnchor = new Map<string, BotChatMessage[]>();
  for (const message of messages) {
    if (!isEligibleBotTarget(message)) continue;
    const refs = message.replyTo.length > 0
      ? message.replyTo
      : (message.turnId ? turnReplyTo.get(message.turnId) ?? [] : []);
    if (refs.length === 0) continue;
    for (const rawAnchor of refs) {
      const anchor = rawAnchor.trim();
      if (!anchor) continue;
      let bucket = followupsByAnchor.get(anchor);
      if (!bucket) {
        bucket = [];
        followupsByAnchor.set(anchor, bucket);
      }
      if (!bucket.some((existing) => existing.id === message.id)) {
        bucket.push(message);
      }
    }
  }

  const entriesByTarget = new Map<string, QuoteReplyEntry[]>();
  const seenUserMessageIds = new Set<string>();
  const seenUserInputIds = new Set<string>();

  for (const message of messages) {
    if (!isEligibleQuoteUserMessage(message)) continue;
    if (seenUserMessageIds.has(message.id)) continue;
    if (message.inputId && seenUserInputIds.has(message.inputId)) continue;

    const rawRef = message.quoteRefs[0]!.trim();
    const canonicalTargetId = canonicalIdOf.get(rawRef);
    if (!canonicalTargetId || !targetMessages.has(canonicalTargetId)) continue;

    seenUserMessageIds.add(message.id);
    if (message.inputId) seenUserInputIds.add(message.inputId);

    const matchedFollowups = new Map<string, BotChatMessage>();
    for (const key of userAnchorKeys(message)) {
      const candidates = followupsByAnchor.get(key);
      if (!candidates) continue;
      for (const candidate of candidates) {
        if (candidate.id === canonicalTargetId) continue;
        if (!matchedFollowups.has(candidate.id)) {
          matchedFollowups.set(candidate.id, candidate);
        }
      }
    }
    const botFollowups = [...matchedFollowups.values()].sort(
      (left, right) => (messageOrder.get(left.id) ?? 0) - (messageOrder.get(right.id) ?? 0),
    );

    const entry: QuoteReplyEntry = {
      userMessage: message,
      quoteExcerpt: (message.quoteRefs[1] ?? '').trim(),
      botFollowups,
    };

    let list = entriesByTarget.get(canonicalTargetId);
    if (!list) {
      list = [];
      entriesByTarget.set(canonicalTargetId, list);
    }
    list.push(entry);
  }

  const byTargetId = new Map<string, BotReplyThreadSummary>();
  for (const [targetMessageId, entries] of entriesByTarget) {
    if (entries.length === 0) continue;
    const targetMessage = targetMessages.get(targetMessageId);
    if (!targetMessage) continue;
    byTargetId.set(targetMessageId, {
      targetMessageId,
      targetMessage,
      entries,
      count: entries.length,
      latestReply: entries[entries.length - 1]!.userMessage,
    });
  }

  return { byTargetId, canonicalIdOf, targetMessages };
}

export function replyThreadForMessage(
  index: BotReplyThreadIndex | null | undefined,
  messageId: string | null | undefined,
): BotReplyThreadSummary | undefined {
  if (!index || !messageId) return undefined;
  const trimmed = messageId.trim();
  if (!trimmed) return undefined;
  const canonicalId = index.canonicalIdOf.get(trimmed) ?? trimmed;
  return index.byTargetId.get(canonicalId);
}

export function replyThreadForRow(
  index: BotReplyThreadIndex | null | undefined,
  row: ReplyThreadIndexRow | null | undefined,
): BotReplyThreadSummary | undefined {
  if (!index || !row || row.type === 'separator' || row.type === 'activity') return undefined;
  if (row.type === 'message') {
    return replyThreadForMessage(index, row.message.id);
  }
  const candidates: string[] = [];
  if (row.message?.id) candidates.push(row.message.id);
  for (const alias of row.aliases) {
    if (alias) candidates.push(alias);
  }
  for (const entry of row.messages) {
    if (entry.id) candidates.push(entry.id);
  }
  if (row.id) candidates.push(row.id);
  for (const candidate of candidates) {
    const found = replyThreadForMessage(index, candidate);
    if (found) return found;
  }
  return undefined;
}

export function resolveReplyThreadOrigin(
  index: BotReplyThreadIndex | null | undefined,
  messageId: string | null | undefined,
): BotChatMessage | undefined {
  if (!index || !messageId) return undefined;
  const trimmed = messageId.trim();
  if (!trimmed) return undefined;
  const canonicalId = index.canonicalIdOf.get(trimmed) ?? trimmed;
  return index.targetMessages.get(canonicalId);
}

export function formatReplyPreviewText(
  message: Pick<BotChatMessage, 'content' | 'images' | 'attachments' | 'resourceFeedback' | 'taskRefs'>,
  labels: { readonly image: string; readonly attachment: string },
): string {
  const clean = message.content.replace(/\s+/g, ' ').trim();
  if (clean) return clean;
  if (message.images?.length || message.attachments?.some((item) => item.kind === 'image')) {
    return labels.image;
  }
  if (message.attachments?.length || message.resourceFeedback?.length || message.taskRefs?.length) {
    return labels.attachment;
  }
  return '';
}
