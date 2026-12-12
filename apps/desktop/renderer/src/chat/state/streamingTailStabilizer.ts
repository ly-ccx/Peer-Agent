/**
 * 只改流式开放尾的展示文本。已闭合块、复制原文和持久化内容都不经过这里。
 * 未闭合围栏原样返回，避免把代码里的星号补成行内语法。
 */
export const STREAMING_LINK_PREFIX = 'peer-stream-pending:';

// CommonMark info strings after ``` may contain spaces or symbols (e.g. `html canvas`, `c++`),
// as long as a backtick fence info string does not contain backticks.
const FENCE_LINE = /^(?:(```+)([^`]*)|(~~~+)(.*))$/;
const RULE_LINE = /^(-{3,}|\*{3,}|_{3,})$/;

function fenceMarker(token: string): string {
  return token.startsWith('~') ? '~'.repeat(token.length) : '`'.repeat(token.length);
}

function hasUnclosedFence(text: string): boolean {
  let fence: string | null = null;
  for (const line of text.split('\n')) {
    const trimmed = line.trim();
    const match = trimmed.match(FENCE_LINE);
    if (!fence) {
      if (match) fence = fenceMarker((match[1] ?? match[3])!);
      continue;
    }
    const ch = fence[0]!;
    if (trimmed.startsWith(fence) && trimmed.slice(fence.length).replace(new RegExp(`^${ch}*`), '').trim() === '') {
      fence = null;
    }
  }
  return fence !== null;
}

function isWordChar(char: string | undefined): boolean {
  return Boolean(char && /[\p{L}\p{N}]/u.test(char));
}

function skipCodeRun(text: string, index: number, codeLength: number): { index: number; codeLength: number } {
  let end = index;
  while (text[end] === '`') end += 1;
  const length = end - index;
  if (codeLength === 0) return { index: end, codeLength: length };
  if (codeLength === length) return { index: end, codeLength: 0 };
  return { index: end, codeLength };
}

function closeInlineCode(text: string): string {
  let openAt = -1;
  let openLength = 0;
  let codeLength = 0;
  let index = 0;
  while (index < text.length) {
    // In CommonMark, backslashes are literal inside inline code spans (e.g. `\` is closed!).
    if (codeLength === 0 && text[index] === '\\') {
      index += 2;
      continue;
    }
    if (text[index] !== '`') {
      index += 1;
      continue;
    }
    const next = skipCodeRun(text, index, codeLength);
    if (codeLength === 0) {
      openAt = index;
      openLength = next.index - index;
    } else if (next.codeLength === 0) {
      openAt = -1;
      openLength = 0;
    }
    codeLength = next.codeLength;
    index = next.index;
  }
  if (openLength === 0 || openAt < 0) return text;
  if (!text.slice(openAt + openLength).trim()) return text;
  return text + '`'.repeat(openLength);
}

function rewriteTrailingLink(text: string): string {
  let codeLength = 0;
  let index = 0;
  while (index < text.length) {
    const char = text[index];
    if (codeLength === 0 && char === '\\') {
      index += 2;
      continue;
    }
    if (char === '`') {
      const next = skipCodeRun(text, index, codeLength);
      codeLength = next.codeLength;
      index = next.index;
      continue;
    }
    if (codeLength > 0 || char !== '[') {
      index += 1;
      continue;
    }
    const labelEnd = text.indexOf(']', index + 1);
    if (labelEnd < 0 || text.slice(index + 1, labelEnd).includes('\n')) {
      index += 1;
      continue;
    }
    let cursor = labelEnd + 1;
    while (cursor < text.length && (text[cursor] === ' ' || text[cursor] === '\t')) cursor += 1;
    if (text[cursor] !== '(') {
      index = labelEnd;
      continue;
    }
    const urlStart = cursor + 1;
    if (text.indexOf('\n', urlStart) >= 0) {
      index = urlStart;
      continue;
    }
    let depth = 0;
    let closedAt = -1;
    for (let scan = urlStart; scan < text.length; scan += 1) {
      const urlChar = text[scan];
      if (urlChar === '\\') {
        scan += 1;
        continue;
      }
      if (urlChar === '(') depth += 1;
      else if (urlChar === ')') {
        if (depth === 0) {
          closedAt = scan;
          break;
        }
        depth -= 1;
      }
    }
    if (closedAt >= 0) {
      index = closedAt;
      continue;
    }
    const label = text.slice(index + 1, labelEnd);
    if (!label.trim()) return text;
    return `${text.slice(0, index)}[${label}](${STREAMING_LINK_PREFIX}1)`;
  }
  return text;
}

type Marker = '**' | '__' | '~~' | '*' | '_';

function markerAt(text: string, index: number): Marker | null {
  const two = text.slice(index, index + 2);
  if (two === '**' || two === '__' || two === '~~') return two;
  const one = text[index];
  if (one === '*' || one === '_') return one;
  return null;
}

function isListMarker(text: string, index: number): boolean {
  if (text[index] !== '*' && text[index] !== '+' && text[index] !== '-') return false;
  const lineStart = text.lastIndexOf('\n', index - 1) + 1;
  if (text.slice(lineStart, index).trim() !== '') return false;
  return text[index + 1] === ' ' || text[index + 1] === '\t';
}

function lineIsRule(text: string, index: number): boolean {
  const lineStart = text.lastIndexOf('\n', index - 1) + 1;
  const lineEnd = text.indexOf('\n', index);
  const line = text.slice(lineStart, lineEnd < 0 ? text.length : lineEnd).trim();
  return RULE_LINE.test(line);
}

function closeEmphasis(text: string): string {
  const stack: { marker: Marker; index: number }[] = [];
  let codeLength = 0;
  let index = 0;
  while (index < text.length) {
    const char = text[index];
    if (codeLength === 0 && char === '\\') {
      index += 2;
      continue;
    }
    if (char === '`') {
      const next = skipCodeRun(text, index, codeLength);
      codeLength = next.codeLength;
      index = next.index;
      continue;
    }
    if (codeLength > 0) {
      index += 1;
      continue;
    }
    const marker = markerAt(text, index);
    if (!marker || lineIsRule(text, index) || (marker === '*' && isListMarker(text, index))) {
      index += 1;
      continue;
    }
    const previous = text[index - 1];
    const next = text[index + marker.length];
    if (isWordChar(previous) && isWordChar(next)) {
      index += marker.length;
      continue;
    }
    const previousSpace = previous === undefined || /\s/.test(previous);
    const nextSpace = next === undefined || /\s/.test(next);
    const canOpen = !nextSpace && !isWordChar(previous);
    const canClose = !previousSpace && !isWordChar(next);
    let openIndex = -1;
    for (let cursor = stack.length - 1; cursor >= 0; cursor -= 1) {
      if (stack[cursor]?.marker === marker) {
        openIndex = cursor;
        break;
      }
    }
    if (canClose && openIndex >= 0) stack.splice(openIndex, 1);
    else if (canOpen) stack.push({ marker, index });
    index += marker.length;
  }
  const pending = stack.filter((item) => text.slice(item.index + item.marker.length).trim().length > 0);
  if (pending.length === 0) return text;
  return text + pending.reverse().map((item) => item.marker).join('');
}

function looksLikeDelimiterLine(line: string): boolean {
  const trimmed = line.trim();
  return trimmed.includes('|') && trimmed.includes('-') && /^[\s|:-]+$/.test(trimmed);
}

function holdGrowingTable(text: string): string {
  if (!text || text.endsWith('\n')) return text;
  const lines = text.split('\n');
  const delimiter = lines[lines.length - 1] ?? '';
  const header = lines[lines.length - 2];
  if (!header || !header.includes('|') || !looksLikeDelimiterLine(delimiter)) return text;
  lines[lines.length - 1] = delimiter.replace(/-/g, '-\u200b');
  return lines.join('\n');
}

/** 线性补齐流式尾部。调用方只把结果送去解析，不写回消息原文。 */
export function stabilizeStreamingTail(text: string): string {
  if (!text || hasUnclosedFence(text)) return text;
  return holdGrowingTable(closeEmphasis(rewriteTrailingLink(closeInlineCode(text))));
}
