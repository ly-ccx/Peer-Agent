const legacyHandoff = /^Continue from the stored Matter files\.\s*(\{[\s\S]*)$/;
const sameRunTail = /\r?\n\r?\nMatter\s+\S+\s+run\s+\S+\.\s+Continue in this same run and worktree\.[\s\S]*$/;
const standaloneSameRun = /^Matter\s+\S+\s+run\s+\S+\.\s+Continue in this same run and worktree\.[\s\S]*$/;
const specFooter = /\r?\n\r?\nAuthoritative specification:\s*\S+[\s\S]*$/;
const standaloneSpecFooter = /^Authoritative specification:\s*\S+[\s\S]*$/;
const mustFixBlock = /(?:^|\r?\n)mustFix:\r?\n((?:- [^\r\n]+(?:\r?\n|$))+)/;

function extractMustFixItems(tail: string, body: string): string[] {
  const block = mustFixBlock.exec(tail)?.[1];
  if (!block) return [];
  const normalizedBody = body.replace(/\s+/g, ' ').trim();
  const seen = new Set<string>();
  const items: string[] = [];
  for (const line of block.split(/\r?\n/)) {
    const item = line.replace(/^- /, '').trim();
    if (!item || item.includes('.peer-agent') || item.includes('absolutePath')) continue;
    const normalizedItem = item.replace(/\s+/g, ' ');
    if (normalizedBody.includes(normalizedItem) || seen.has(normalizedItem)) continue;
    seen.add(normalizedItem);
    items.push(item);
  }
  return items;
}

function stripHostSpecFooter(content: string): { readonly matched: boolean; readonly text: string } {
  if (standaloneSpecFooter.test(content)) return { matched: true, text: '' };
  if (specFooter.test(content)) return { matched: true, text: content.replace(specFooter, '').trimEnd() };
  return { matched: false, text: content };
}

/** Project the old handoff envelope without changing the stored conversation. */
export function projectStoredMatterAssignment(content: string, description: string): string {
  const envelope = legacyHandoff.exec(content)?.[1];
  if (envelope) {
    try {
      const value: unknown = JSON.parse(envelope);
      const brief = value && typeof value === 'object' && 'brief' in value && value.brief;
      if (typeof brief === 'string' && brief.trim() && !brief.includes('.peer-agent')
        && !brief.includes('"absolutePath"')) return `${brief.trim()}\n\n${description}`;
    } catch {
      // Older hosts could truncate the serialized envelope mid-field.
    }
    return description;
  }
  const stripped = stripHostSpecFooter(content);
  if (stripped.matched) return stripped.text || description;
  return content;
}

/**
 * Project read-only Matter user messages (initial briefs and same-run follow-ups)
 * by stripping host-appended run/spec metadata without mutating stored JSONL.
 */
export function projectStoredMatterUserMessage(
  content: string,
  description: string,
  mustFixHeading = '需修复项',
): string {
  if (legacyHandoff.test(content)) return projectStoredMatterAssignment(content, description);

  const sameRunMatch = sameRunTail.exec(content) ?? standaloneSameRun.exec(content);
  if (sameRunMatch) {
    const tail = sameRunMatch[0];
    const rawBody = sameRunMatch.index > 0 ? content.slice(0, sameRunMatch.index).trimEnd() : '';
    const body = stripHostSpecFooter(rawBody).text;
    const mustFixItems = extractMustFixItems(tail, body);
    if (mustFixItems.length > 0) {
      const mustFixText = `${mustFixHeading}：\n${mustFixItems.map(item => `- ${item}`).join('\n')}`;
      return body ? `${body}\n\n${mustFixText}` : mustFixText;
    }
    return body || description;
  }

  const stripped = stripHostSpecFooter(content);
  if (stripped.matched) return stripped.text || description;
  return content;
}
