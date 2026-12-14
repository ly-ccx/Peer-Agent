export type MarkdownLinkToken = {
  start: number;
  end: number;
  label: string;
  destination: string;
};

export type MarkdownImageToken = {
  start: number;
  end: number;
  alt: string;
  destination: string;
};

export type MarkdownAutolinkToken =
  | {
      start: number;
      end: number;
      kind: 'external';
      href: string;
      text: string;
    }
  | {
      start: number;
      end: number;
      kind: 'file';
      destination: string;
      path: string;
      text: string;
    };

const CONTROL_CHAR_RE = /[\u0000-\u001f\u007f]/;
const LINE_ANCHOR_FRAGMENT_RE = /^L\d+(?:-L\d+)?$/;
const BARE_URL_START_RE = /https?:\/\//gi;
const BARE_URL_LEADING_BOUNDARY_RE = /[\s([{'"“‘（【《「『〈〔［｛：，。；、！？—–]/;
const BARE_URL_STOP_RE = /[\s<>"`，。！？；：、】）》（【《「」『』〈〉〔〕［］｛｝“”‘’]/;
const BARE_URL_TRAILING_PUNCT_RE = /[.,;:!?'"，。！？；：、】）》」』〉〕］｝”’]$/;

function findClosingBracket(text: string, openingIndex: number): number {
  let depth = 0;
  let codeFenceLength = 0;

  for (let index = openingIndex + 1; index < text.length; index += 1) {
    const char = text[index];
    if (char === '\\') {
      index += 1;
      continue;
    }
    if (char === '`') {
      let runEnd = index + 1;
      while (text[runEnd] === '`') runEnd += 1;
      const runLength = runEnd - index;
      if (codeFenceLength === 0) codeFenceLength = runLength;
      else if (runLength === codeFenceLength) codeFenceLength = 0;
      index = runEnd - 1;
      continue;
    }
    if (codeFenceLength > 0) continue;
    if (char === '[') depth += 1;
    if (char === ']' && depth === 0) return index;
    if (char === ']') depth -= 1;
  }

  return -1;
}

function readDestination(text: string, openingIndex: number) {
  let index = openingIndex + 1;
  while (index < text.length && /[ \t]/.test(text[index])) index += 1;

  if (text[index] === '<') {
    const destinationStart = index + 1;
    index += 1;
    while (index < text.length) {
      if (text[index] === '\\') {
        index += 2;
        continue;
      }
      if (text[index] === '>') {
        const destination = text.slice(destinationStart, index);
        index += 1;
        while (index < text.length && /[ \t]/.test(text[index])) index += 1;
        return text[index] === ')' ? { destination, end: index + 1 } : null;
      }
      if (text[index] === '\n') return null;
      index += 1;
    }
    return null;
  }

  const destinationStart = index;
  let depth = 0;
  while (index < text.length) {
    const char = text[index];
    if (char === '\\') {
      index += 2;
      continue;
    }
    if (char === '(') depth += 1;
    if (char === ')') {
      if (depth === 0) {
        return {
          destination: text.slice(destinationStart, index).trim(),
          end: index + 1,
        };
      }
      depth -= 1;
    }
    if (char === '\n') return null;
    index += 1;
  }
  return null;
}

/** Finds the next inline Markdown link without letting formatting inside its label win token priority. */
export function findMarkdownLink(text: string, from = 0): MarkdownLinkToken | null {
  let openingIndex = text.indexOf('[', from);
  while (openingIndex >= 0) {
    if (openingIndex > 0 && text[openingIndex - 1] === '!' && text[openingIndex - 2] !== '\\') {
      openingIndex = text.indexOf('[', openingIndex + 1);
      continue;
    }

    const closingIndex = findClosingBracket(text, openingIndex);
    if (closingIndex < 0) return null;
    let destinationOpening = closingIndex + 1;
    while (destinationOpening < text.length && /[ \t]/.test(text[destinationOpening])) {
      destinationOpening += 1;
    }
    if (text[destinationOpening] !== '(') {
      openingIndex = text.indexOf('[', openingIndex + 1);
      continue;
    }

    const parsedDestination = readDestination(text, destinationOpening);
    if (!parsedDestination || !parsedDestination.destination) {
      openingIndex = text.indexOf('[', openingIndex + 1);
      continue;
    }

    return {
      start: openingIndex,
      end: parsedDestination.end,
      label: text.slice(openingIndex + 1, closingIndex),
      destination: parsedDestination.destination.replace(/\\([\\`()\[\]])/g, '$1'),
    };
  }

  return null;
}

export function findMarkdownImage(text: string, fromIndex = 0): MarkdownImageToken | null {
  let bangIndex = text.indexOf('![', fromIndex);

  while (bangIndex >= 0) {
    if (bangIndex > 0 && text[bangIndex - 1] === '\\') {
      bangIndex = text.indexOf('![', bangIndex + 2);
      continue;
    }

    const openingIndex = bangIndex + 1;
    const closingIndex = findClosingBracket(text, openingIndex);
    if (closingIndex < 0) {
      bangIndex = text.indexOf('![', bangIndex + 2);
      continue;
    }

    let destinationOpening = closingIndex + 1;
    while (destinationOpening < text.length && /[ \t]/.test(text[destinationOpening])) {
      destinationOpening += 1;
    }
    if (text[destinationOpening] !== '(') {
      bangIndex = text.indexOf('![', bangIndex + 2);
      continue;
    }

    const parsedDestination = readDestination(text, destinationOpening);
    if (parsedDestination && parsedDestination.destination) {
      return {
        start: bangIndex,
        end: parsedDestination.end,
        alt: text.slice(openingIndex + 1, closingIndex),
        destination: parsedDestination.destination.replace(/\\([\\`()\[\]])/g, '$1'),
      };
    }

    bangIndex = text.indexOf('![', bangIndex + 2);
  }

  return null;
}

export function safeExternalHref(destination: string): string | null {
  const trimmed = destination.trim();
  if (!trimmed || CONTROL_CHAR_RE.test(trimmed)) return null;
  if (/^mailto:/i.test(trimmed)) {
    const rest = trimmed.slice('mailto:'.length);
    return rest.length > 0 && !/[\s<>]/.test(rest) ? trimmed : null;
  }
  if (!/^https?:\/\//i.test(trimmed) || /[<>]/.test(trimmed)) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    if (!parsed.hostname || !/[a-z0-9]/i.test(parsed.hostname)) return null;
    return trimmed;
  } catch {
    return null;
  }
}

/**
 * 仅解码本机 file:// URI（空主机或 localhost）为本地文件路径。
 * 拒绝远程/UNC 主机、控制字符、NUL 与非法百分号编码；
 * 仅保留 #L12 / #L12-L30 行号锚点，安全剥离普通 #fragment 与 ?query。
 */
export function parseLocalFileHref(destination: string): string | null {
  const trimmed = destination.trim();
  if (!trimmed || CONTROL_CHAR_RE.test(trimmed)) return null;
  const match = /^file:\/\/([^/?#\\]*)(\/.*)$/i.exec(trimmed);
  if (!match) return null;

  const authority = match[1]!;
  if (authority !== '' && authority.toLowerCase() !== 'localhost') return null;

  const rest = match[2]!;
  const hashIndex = rest.indexOf('#');
  const beforeHash = hashIndex >= 0 ? rest.slice(0, hashIndex) : rest;
  const fragment = hashIndex >= 0 ? rest.slice(hashIndex + 1) : '';
  const queryIndex = beforeHash.indexOf('?');
  const rawPath = queryIndex >= 0 ? beforeHash.slice(0, queryIndex) : beforeHash;

  let decodedPath: string;
  try {
    decodedPath = decodeURIComponent(rawPath);
  } catch {
    return null;
  }

  if (!decodedPath || CONTROL_CHAR_RE.test(decodedPath)) return null;
  if (decodedPath.startsWith('//') || decodedPath.startsWith('/\\')) return null;

  const normalizedPath = /^\/[A-Za-z]:[\\/]/.test(decodedPath)
    ? decodedPath.slice(1)
    : decodedPath;

  if (!normalizedPath || normalizedPath === '/' || /^[A-Za-z]:[\\/]?$/.test(normalizedPath)) {
    return null;
  }

  const lineAnchor = LINE_ANCHOR_FRAGMENT_RE.test(fragment) ? `#${fragment}` : '';
  return `${normalizedPath}${lineAnchor}`;
}

function isEscaped(text: string, index: number): boolean {
  let backslashes = 0;
  for (let i = index - 1; i >= 0 && text[i] === '\\'; i -= 1) {
    backslashes += 1;
  }
  return backslashes % 2 === 1;
}

function countChar(text: string, target: string): number {
  let count = 0;
  for (let i = 0; i < text.length; i += 1) {
    if (text[i] === target) count += 1;
  }
  return count;
}

function scanBareUrlEnd(text: string, start: number): number {
  let index = start;
  let parenDepth = 0;
  let bracketDepth = 0;
  let braceDepth = 0;

  while (index < text.length) {
    const char = text[index]!;
    if (CONTROL_CHAR_RE.test(char) || BARE_URL_STOP_RE.test(char)) break;
    if (char === '(') {
      parenDepth += 1;
    } else if (char === ')') {
      if (parenDepth === 0) break;
      parenDepth -= 1;
    } else if (char === '[') {
      bracketDepth += 1;
    } else if (char === ']') {
      if (bracketDepth === 0) break;
      bracketDepth -= 1;
    } else if (char === '{') {
      braceDepth += 1;
    } else if (char === '}') {
      if (braceDepth === 0) break;
      braceDepth -= 1;
    }
    index += 1;
  }

  return index;
}

function trimBareUrlCandidate(candidate: string): string {
  let trimmed = candidate;
  while (trimmed.length > 0) {
    if (BARE_URL_TRAILING_PUNCT_RE.test(trimmed)) {
      trimmed = trimmed.slice(0, -1);
      continue;
    }
    const last = trimmed[trimmed.length - 1];
    if (last === ')' && countChar(trimmed, ')') > countChar(trimmed, '(')) {
      trimmed = trimmed.slice(0, -1);
      continue;
    }
    if (last === ']' && countChar(trimmed, ']') > countChar(trimmed, '[')) {
      trimmed = trimmed.slice(0, -1);
      continue;
    }
    if (last === '}' && countChar(trimmed, '}') > countChar(trimmed, '{')) {
      trimmed = trimmed.slice(0, -1);
      continue;
    }
    break;
  }
  return trimmed;
}

function findAngleAutolink(text: string, from: number): MarkdownAutolinkToken | null {
  let openIndex = text.indexOf('<', from);
  while (openIndex >= 0) {
    if (isEscaped(text, openIndex)) {
      openIndex = text.indexOf('<', openIndex + 1);
      continue;
    }
    const closeIndex = text.indexOf('>', openIndex + 1);
    if (closeIndex < 0) return null;

    const inner = text.slice(openIndex + 1, closeIndex);
    if (inner && !/[\s<]/.test(inner) && !CONTROL_CHAR_RE.test(inner)) {
      const externalHref = safeExternalHref(inner);
      if (externalHref) {
        return {
          start: openIndex,
          end: closeIndex + 1,
          kind: 'external',
          href: externalHref,
          text: inner,
        };
      }
      const localPath = parseLocalFileHref(inner);
      if (localPath) {
        return {
          start: openIndex,
          end: closeIndex + 1,
          kind: 'file',
          destination: inner,
          path: localPath,
          text: inner,
        };
      }
    }

    openIndex = text.indexOf('<', openIndex + 1);
  }
  return null;
}

function findBareUrlAutolink(text: string, from: number): MarkdownAutolinkToken | null {
  const pattern = new RegExp(BARE_URL_START_RE.source, 'gi');
  pattern.lastIndex = from;
  let match: RegExpExecArray | null;

  while ((match = pattern.exec(text)) !== null) {
    const start = match.index;
    if (start > 0 && !BARE_URL_LEADING_BOUNDARY_RE.test(text[start - 1]!)) {
      continue;
    }
    const rawEnd = scanBareUrlEnd(text, start);
    const trimmed = trimBareUrlCandidate(text.slice(start, rawEnd));
    const href = safeExternalHref(trimmed);
    if (href) {
      return {
        start,
        end: start + trimmed.length,
        kind: 'external',
        href,
        text: trimmed,
      };
    }
  }

  return null;
}

/** 查找下一个 GFM 尖括号自动链接（http/https/mailto/本地 file://）或正文裸 http(s):// URL。 */
export function findMarkdownAutolink(text: string, from = 0): MarkdownAutolinkToken | null {
  const angle = findAngleAutolink(text, from);
  const bare = findBareUrlAutolink(text, from);
  if (!angle) return bare;
  if (!bare) return angle;
  return angle.start <= bare.start ? angle : bare;
}
