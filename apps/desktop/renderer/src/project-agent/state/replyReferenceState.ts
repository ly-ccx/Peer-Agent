import type { BotChatMessage, ConversationDisplayRow } from './botConversationState';
import type { BotReplyRow } from './botReplyContinuity';

export interface ReplyAnchor {
  readonly author: string | null;
  readonly excerpt: string;
  readonly createdAt?: string;
}

function stripQuoteLinePrefixes(line: string): string {
  let current = line;
  if (/^\s*```[\w-]*\s*$/.test(current)) return '';
  for (;;) {
    const next = current
      .replace(/^\s*>(?:\s+|$)/, '')
      .replace(/^\s*#{1,6}\s+/, '')
      .replace(/^\s*[-*+]\s+/, '');
    if (next === current) return current;
    current = next;
  }
}

/**
 * Strip Markdown syntax noise for single-line quote previews while preserving
 * readable prose. Falls back to the normalized trimmed input if stripping would
 * produce an empty preview.
 */
export function formatQuoteExcerpt(raw: string): string {
  const fallback = raw.replace(/\s+/g, ' ').trim();
  if (!fallback) return '';

  const withoutBlockPrefixes = raw
    .split(/\r?\n/)
    .map(stripQuoteLinePrefixes)
    .join(' ');

  const codeSpans: string[] = [];
  let marker = '\u001F';
  while (withoutBlockPrefixes.includes(marker)) marker += '\u001F';
  const withPlaceholders = withoutBlockPrefixes.replace(
    /``([^`]+)``|`([^`]+)`/g,
    (_, dbl: string | undefined, sgl: string | undefined) => {
      const index = codeSpans.length;
      codeSpans.push(dbl ?? sgl ?? '');
      return `${marker}C${index}${marker}`;
    },
  );

  let text = withPlaceholders
    .replace(/!\[([^\]]*)\]\((?:[^()]+|\([^)]*\))*\)/g, '$1')
    .replace(/\[([^\]]+)\]\((?:[^()]+|\([^)]*\))+\)/g, '$1');

  for (let pass = 0; pass < 3; pass += 1) {
    const next = text
      .replace(/\*\*([^\s*](?:[\s\S]*?[^\s*])?)\*\*/g, '$1')
      .replace(/__([^\s_](?:[\s\S]*?[^\s_])?)__/g, '$1')
      .replace(/~~([^\s~](?:[\s\S]*?[^\s~])?)~~/g, '$1')
      .replace(/(?<!\*)\*([^\s*](?:[^*]*[^\s*])?)\*(?!\*)/g, '$1');
    if (next === text) break;
    text = next;
  }

  const restored = text.replace(
    new RegExp(`${marker}C(\\d+)${marker}`, 'g'),
    (_, index: string) => codeSpans[Number(index)] ?? '',
  );

  const cleaned = restored.replace(/\s+/g, ' ').trim();
  return cleaned || fallback;
}

/** Loaded source facts only. Visual clamping never truncates the stored quote. */
export function replyAnchorsForMessages(messages: readonly BotChatMessage[], labels: { readonly user: string; readonly bot: string }): ReadonlyMap<string, ReplyAnchor> {
  return new Map(messages.map(message => [message.id, {
    author: message.kind === 'user_input' && message.role === 'user' ? labels.user
      : message.kind === 'agent_reply' && message.role === 'assistant' ? labels.bot : null,
    excerpt: message.content.replace(/\s+/g, ' ').trim(),
    ...(message.createdAt && Number.isFinite(Date.parse(message.createdAt)) ? { createdAt: message.createdAt } : {}),
  }]));
}

/** Routing anchors remain intact; only context that adds information is shown. */
export function replyReferencesForRows<Row extends ConversationDisplayRow | BotReplyRow>(rows: readonly Row[]): ReadonlyMap<Row, readonly string[]> {
  const references = new Map<Row, readonly string[]>();
  const loadedInputs = new Map<string, string>();
  for (const row of rows) {
    if (row.type !== 'message' || row.message.kind !== 'user_input' || !row.message.inputId) continue;
    loadedInputs.set(row.message.inputId, row.message.id);
    loadedInputs.set(`input-${row.message.inputId}`, row.message.id);
  }
  let preceding: ConversationDisplayRow | BotReplyRow | undefined;
  for (const row of rows) {
    if (row.type === 'separator') continue;
    const anchors = row.type === 'reply' ? row.replyTo : row.type === 'activity' ? row.activity.replyTo : row.message.replyTo;
    const ids = [...new Set(anchors.map(id => loadedInputs.get(id) ?? id))];
    const message = row.type === 'reply' ? row.message : row.type === 'message' ? row.message : undefined;
    const explicit = message && (message.proactive || message.quoteRefs.length > 0);
    const continuation = !explicit && ids.length === 1 && preceding?.type === 'message'
      && preceding.message.kind === 'user_input' && preceding.message.id === ids[0];
    references.set(row, continuation ? [] : ids);
    // Public slice paragraphs still belong to the same user input.
    if (row.type === 'message' && row.message.kind === 'agent_turn') continue;
    preceding = row;
  }
  return references;
}
