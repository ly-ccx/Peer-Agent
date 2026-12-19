import type { ConversationDisplayRow } from './botConversationState';
import type { BotReplyRow } from './botReplyContinuity';
import { agentActivityPresentationId } from './agentActivityState.ts';

const BOTTOM_EPSILON = 2;

export function hasConversationScrollBelow({ scrollHeight, clientHeight, scrollTop }: {
  readonly scrollHeight: number;
  readonly clientHeight: number;
  readonly scrollTop: number;
}) {
  const remaining = scrollHeight - clientHeight - Math.max(0, scrollTop);
  return clientHeight > 0 && remaining > BOTTOM_EPSILON;
}

export function showConversationLatest(detached: boolean | undefined, following: boolean, canScrollDown: boolean) {
  return Boolean(detached) || (!following && canScrollDown);
}

/** A receipt may replace a provisional message ID, but it is still the same input. */
export const conversationRowKey = (row: ConversationDisplayRow | BotReplyRow) => row.type === 'reply' ? row.id : row.type === 'message'
  ? row.message.kind === 'agent_activity' && row.message.agentActivity ? agentActivityPresentationId(row.message.agentActivity)
    : row.message.kind === 'user_input' && row.message.inputId ? `input-${row.message.inputId}`
    : row.message.kind === 'system_card' ? row.message.meta.collapsedDuplicates?.firstId ?? row.message.id : row.message.id
  : row.type === 'activity' ? `live-${row.activity.turnId}` : row.id;

/** Measured row geometry; offsets include each row's trailing spacing. */
export function conversationOffsets(keys: readonly string[], heights: ReadonlyMap<string, number>, estimate = 72): number[] {
  const offsets = [0];
  for (const key of keys) offsets.push(offsets.at(-1)! + (heights.get(key) ?? estimate));
  return offsets;
}

export function conversationRowAt(offsets: readonly number[], top: number): number {
  let low = 0, high = Math.max(0, offsets.length - 2);
  while (low < high) {
    const middle = Math.ceil((low + high) / 2);
    if (offsets[middle]! <= top) low = middle;
    else high = middle - 1;
  }
  return low;
}

export const CONVERSATION_LIGHT_ROW_LIMIT = 24;
export const CONVERSATION_HEAVY_CHAR_LIMIT = 12_000;
const HEAVY_CODE_LINES = 40;
const LARGE_TABLE_ROWS = 8;

export function conversationRowText(row: ConversationDisplayRow | BotReplyRow): string {
  if (row.type === 'reply') {
    const paragraphs = Array.isArray(row.paragraphs) ? row.paragraphs : [];
    return [row.message?.content, ...paragraphs.map((paragraph) => paragraph.text), row.activity?.replyText]
      .filter((part): part is string => typeof part === 'string' && part.length > 0)
      .join('\n');
  }
  if (row.type === 'activity') return row.activity.replyText ?? '';
  if (row.type === 'message') {
    const narration = row.narration?.map((segment) => segment.text).filter((text): text is string => typeof text === 'string').join('\n') ?? '';
    const content = typeof row.message?.content === 'string' ? row.message.content : '';
    return [content, narration].filter((part) => part.length > 0).join('\n');
  }
  return '';
}

function contentWeight(text: string): { chars: number; heavyCodeBlocks: number; largeTables: number } {
  let heavyCodeBlocks = 0;
  let largeTables = 0;
  let inFence = false;
  let fenceLines = 0;
  let tableRows = 0;
  const finishTable = () => {
    if (tableRows >= LARGE_TABLE_ROWS) largeTables += 1;
    tableRows = 0;
  };
  for (const line of text.split('\n')) {
    if (/^\s*(?:`{3,}|~{3,})/.test(line)) {
      if (inFence) {
        if (fenceLines >= HEAVY_CODE_LINES) heavyCodeBlocks += 1;
        fenceLines = 0;
        inFence = false;
      } else {
        inFence = true;
      }
      finishTable();
      continue;
    }
    if (inFence) {
      fenceLines += 1;
      continue;
    }
    if ((line.match(/\|/g) ?? []).length >= 2) {
      tableRows += 1;
      continue;
    }
    finishTable();
  }
  if (inFence && fenceLines >= HEAVY_CODE_LINES) heavyCodeBlocks += 1;
  finishTable();
  return { chars: text.length, heavyCodeBlocks, largeTables };
}

interface RowContentWeight {
  readonly chars: number;
  readonly heavyCodeBlocks: number;
  readonly largeTables: number;
}

const rowWeightCache = new WeakMap<object, { readonly text: string; readonly weight: RowContentWeight }>();

function cachedRowWeight(row: ConversationDisplayRow | BotReplyRow): RowContentWeight {
  const text = conversationRowText(row);
  const cached = rowWeightCache.get(row);
  if (cached && cached.text === text) return cached.weight;
  const weight = contentWeight(text);
  rowWeightCache.set(row, { text, weight });
  return weight;
}

/** Light threads stay fully mounted. Heavy text, code, or tables open the window early. */
export function measureConversationContentWeight(rows: readonly (ConversationDisplayRow | BotReplyRow)[]) {
  let chars = 0;
  let heavyCodeBlocks = 0;
  let largeTables = 0;
  for (const row of rows) {
    const weight = cachedRowWeight(row);
    chars += weight.chars;
    heavyCodeBlocks += weight.heavyCodeBlocks;
    largeTables += weight.largeTables;
  }
  return { chars, heavyCodeBlocks, largeTables };
}

export function conversationVirtualizeAfter(rows: readonly (ConversationDisplayRow | BotReplyRow)[]): number {
  let chars = 0;
  let heavyCodeBlocks = 0;
  let largeTables = 0;
  for (const row of rows) {
    const weight = cachedRowWeight(row);
    chars += weight.chars;
    heavyCodeBlocks += weight.heavyCodeBlocks;
    largeTables += weight.largeTables;
    if (chars > CONVERSATION_HEAVY_CHAR_LIMIT || heavyCodeBlocks >= 2 || largeTables >= 2) return 0;
  }
  return CONVERSATION_LIGHT_ROW_LIMIT;
}

/** Heavy threads virtualize immediately and keep a short overscan. Light threads keep a 24-row floor. */
export function conversationRenderWindow(rows: readonly (ConversationDisplayRow | BotReplyRow)[]) {
  const virtualizeAfter = conversationVirtualizeAfter(rows);
  if (virtualizeAfter === 0) return { overscan: 5, minRows: 8, virtualizeAfter };
  return { overscan: 5, minRows: CONVERSATION_LIGHT_ROW_LIMIT, virtualizeAfter };
}

export function conversationViewport(offsets: readonly number[], top: number, height: number, { overscan = 6, minRows = 24, virtualizeAfter = 40 } = {}) {
  const count = offsets.length - 1;
  if (count <= virtualizeAfter) return { start: 0, end: count, before: 0, after: 0 };
  const first = conversationRowAt(offsets, Math.max(0, top));
  const last = conversationRowAt(offsets, Math.max(0, top) + height);
  let start = Math.max(0, first - overscan);
  const end = Math.min(count, Math.max(start + minRows, last + overscan + 1));
  // Preserve the minRows floor even when scrolled all the way to the bottom of the thread.
  if (end - start < minRows && start > 0) start = Math.max(0, end - minRows);
  return { start, end, before: offsets[start]!, after: offsets[count]! - offsets[end]! };
}

export function restoreConversationOffset(keys: readonly string[], offsets: readonly number[], anchor: { key: string; delta: number }, origin = 0): number | null {
  const index = keys.indexOf(anchor.key);
  return index < 0 ? null : Math.max(0, origin + offsets[index]! - anchor.delta);
}

/** Keep a focused row mounted when a reflow moves the geometric window by a few rows. */
export function includeFocusedConversationRow<T extends { start: number; end: number; before: number; after: number }>(
  view: T, keys: readonly string[], offsets: readonly number[], focusedKey: string | undefined, slack = 24,
): T {
  if (!focusedKey) return view;
  const index = keys.indexOf(focusedKey);
  if (index < 0 || (index >= view.start && index < view.end)) return view;
  if (index < view.start - slack || index >= view.end + slack) return view;
  const start = Math.min(view.start, index);
  const end = Math.max(view.end, index + 1);
  const count = offsets.length - 1;
  return { ...view, start, end, before: offsets[start] ?? 0, after: (offsets[count] ?? 0) - (offsets[end] ?? 0) };
}
