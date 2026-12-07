import type { MarkdownBlock, MarkdownHeadingBlock } from './markdownTypes.ts';
import { sanitizeMarkdownFences } from './markdownFenceSanitizer.ts';
import { parseFenceOpening } from './markdownFenceOpening.ts';
import { parsePeerCanvasDirective } from './richMediaPolicy.ts';
import { normalizeMarkdownSource, sourceLineStarts, type MarkdownSourceText } from './markdownSource.ts';

/** Metadata stays out of the public block shape and is tied to this parse result. */
export const markdownBlockSources = new WeakMap<MarkdownBlock, MarkdownSourceText>();

export type { MarkdownBlock } from './markdownTypes.ts';
export { sanitizeMarkdownFences } from './markdownFenceSanitizer.ts';

function parseListLine(line: string) {
  const unordered = line.match(/^\s*[-*+]\s+(.+)$/);
  if (unordered) return { ordered: false, content: unordered[1] };
  const ordered = line.match(/^\s*(\d+)[.)]\s+(.+)$/);
  if (ordered) return { ordered: true, start: Number(ordered[1]), content: ordered[2] };
  return null;
}

function splitTableRow(line: string) {
  const trimmed = line.trim();
  if (!trimmed.includes('|')) return [];
  const normalized = trimmed.replace(/^\|/, '').replace(/\|$/, '');
  const cells: string[] = [];
  let current = '';
  let escaping = false;
  for (const char of normalized) {
    if (escaping) {
      current += char;
      escaping = false;
      continue;
    }
    if (char === '\\') {
      escaping = true;
      continue;
    }
    if (char === '|') {
      cells.push(current.trim());
      current = '';
      continue;
    }
    current += char;
  }
  cells.push(current.trim());
  return cells;
}

function isTableDelimiterLine(line: string) {
  const cells = splitTableRow(line);
  return cells.length >= 2 && cells.every((cell) => /^:?-{1,}:?$/.test(cell));
}

function isTableStart(lines: readonly string[], index: number) {
  if (index + 1 >= lines.length) return false;
  const headers = splitTableRow(lines[index]);
  return headers.length >= 2 && isTableDelimiterLine(lines[index + 1]);
}

function normalizeTableRow(cells: readonly string[], length: number) {
  return Array.from({ length }, (_, index) => cells[index] ?? '');
}

function looksLikeTableRow(line: string) {
  return splitTableRow(line).length >= 2;
}

function isMarkdownBlockStart(line: string) {
  const trimmed = line.trim();
  return Boolean(
    trimmed.match(/^```/) ||
      trimmed.startsWith('::peer-canvas') ||
      trimmed.startsWith('$$') ||
      trimmed.match(/^(#{1,6})\s+/) ||
      trimmed.match(/^(-{3,}|\*{3,}|_{3,})$/) ||
      trimmed.startsWith('>') ||
      looksLikeTableRow(line) ||
      parseListLine(line),
  );
}

function mathCloser(lines: readonly string[], index: number): number {
  const trimmed = lines[index]?.trim() ?? '';
  if (/^\$\$(.+)\$\$$/.test(trimmed)) return index;
  for (let probe = index + 1; probe < lines.length; probe += 1) {
    const line = lines[probe]?.trim() ?? '';
    if (line === '$$' || (line.endsWith('$$') && line !== '$$')) return probe;
  }
  return -1;
}

export function parseMarkdownBlocks(markdown: string, options?: { readonly holdTrailingRich?: boolean }): readonly MarkdownBlock[] {
  // Pre-parse cleanup: fix high-confidence fence/path-backtick mistakes from model output.
  const cleaned = sanitizeMarkdownFences(markdown);
  const normalized = normalizeMarkdownSource(cleaned);
  const lines = normalized.text.split('\n');
  const lineStarts = sourceLineStarts(normalized.text);
  const blocks: MarkdownBlock[] = [];
  const appendMapped = (block: MarkdownBlock, start: number, length: number) => {
    blocks.push(block);
    // Fence repair can insert/delete characters. Never claim its offsets are original.
    if (cleaned === markdown) markdownBlockSources.set(block, {
      text: normalized.text.slice(start, start + length),
      offsets: normalized.offsets.slice(start, start + length + 1),
    });
  };
  let index = 0;

  while (index < lines.length) {
    const line = lines[index];
    const trimmed = line.trim();
    if (!trimmed) {
      index += 1;
      continue;
    }

    const canvas = trimmed.startsWith('::peer-canvas') ? parsePeerCanvasDirective(trimmed) : null;
    if (canvas) {
      const held = options?.holdTrailingRich && !normalized.text.endsWith('\n') && index === lines.length - 1;
      index += 1;
      blocks.push(held ? { type: 'paragraph', content: trimmed } : { type: 'canvas_file', ...canvas });
      continue;
    }

    if (trimmed.startsWith('$$')) {
      const start = index;
      const closeAt = mathCloser(lines, index);
      let content = '';
      let closed = false;
      if (closeAt === index) {
        content = trimmed.slice(2, -2).trim();
        closed = true;
        index += 1;
      } else if (closeAt > index) {
        const body: string[] = [];
        if (trimmed !== '$$') body.push(trimmed.slice(2));
        for (let cursor = index + 1; cursor < closeAt; cursor += 1) body.push(lines[cursor] ?? '');
        const closing = (lines[closeAt] ?? '').trim();
        if (closing !== '$$') body.push(closing.slice(0, -2));
        content = body.join('\n').trim();
        closed = true;
        index = closeAt + 1;
      } else {
        index = lines.length;
      }
      const held = Boolean(options?.holdTrailingRich && !normalized.text.endsWith('\n') && index >= lines.length);
      if (!closed || held) blocks.push({ type: 'paragraph', content: lines.slice(start, Math.max(index, start + 1)).join('\n') });
      else blocks.push({ type: 'math_block', content, closed: true });
      if (!closed) break;
      continue;
    }

    const fence = parseFenceOpening(trimmed);
    if (fence) {
      const codeLines: string[] = [];
      index += 1;
      let closed = false;
      while (index < lines.length && !lines[index].trim().startsWith('```')) {
        codeLines.push(lines[index]);
        index += 1;
      }
      if (index < lines.length) {
        closed = true;
        index += 1;
      }
      blocks.push({
        type: 'code',
        language: fence.language,
        info: fence.info,
        content: codeLines.join('\n'),
        closed,
      });
      continue;
    }

    const heading = line.match(/^\s*(#{1,6})\s+(.+)$/);
    if (heading) {
      appendMapped({
        type: 'heading',
        depth: heading[1].length as MarkdownHeadingBlock['depth'],
        content: heading[2],
      }, lineStarts[index] + line.length - heading[2].length, heading[2].length);
      index += 1;
      continue;
    }

    if (trimmed.match(/^(-{3,}|\*{3,}|_{3,})$/)) {
      blocks.push({ type: 'rule' });
      index += 1;
      continue;
    }

    if (isTableStart(lines, index)) {
      const headers = splitTableRow(lines[index]);
      const rows: string[][] = [];
      index += 2;
      while (index < lines.length && lines[index].trim()) {
        if (!looksLikeTableRow(lines[index])) break;
        rows.push(normalizeTableRow(splitTableRow(lines[index]), headers.length));
        index += 1;
      }
      blocks.push({
        type: 'table',
        headers,
        rows,
      });
      continue;
    }

    if (trimmed.startsWith('>')) {
      const quoteLines: string[] = [];
      while (index < lines.length) {
        const quote = lines[index].match(/^\s*>\s?(.*)$/);
        if (!quote) break;
        quoteLines.push(quote[1]);
        index += 1;
      }
      blocks.push({ type: 'quote', content: quoteLines.join('\n') });
      continue;
    }

    const listLine = parseListLine(line);
    if (listLine) {
      const items: string[] = [listLine.content];
      const ordered = listLine.ordered;
      const start = listLine.start;
      index += 1;
      while (index < lines.length) {
        const nextListLine = parseListLine(lines[index]);
        if (!nextListLine || nextListLine.ordered !== ordered) break;
        items.push(nextListLine.content);
        index += 1;
      }
      // 空行不结束列表：模型常用「空行 + 编号」写步骤，逐条拆开会在每条之间撑出空行。
      // 空行之后必须仍是同类条目，才并入同一个列表；段落、代码块、标题等照常结束列表。
      while (index < lines.length) {
        let probe = index;
        while (probe < lines.length && !lines[probe].trim()) probe += 1;
        if (probe === index || probe >= lines.length) break;
        const continuation = parseListLine(lines[probe]);
        if (!continuation || continuation.ordered !== ordered) break;
        items.push(continuation.content);
        index = probe + 1;
      }
      blocks.push({ type: 'list', ordered, start, items });
      continue;
    }

    const paragraphStart = lineStarts[index];
    const paragraphLines: string[] = [line];
    index += 1;
    while (index < lines.length && lines[index].trim() && !isMarkdownBlockStart(lines[index])) {
      paragraphLines.push(lines[index]);
      index += 1;
    }
    const content = paragraphLines.join('\n');
    appendMapped({ type: 'paragraph', content }, paragraphStart, content.length);
  }

  return blocks;
}
